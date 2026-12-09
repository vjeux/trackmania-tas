//! Publishing a tiny map to Nadeo Services and the club campaign — the
//! `nadeo-publish.sh` / `nadeo-update.sh` / `nadeo-playcheck.sh` chain as one
//! program, in two halves:
//!
//! - `tinyctl publish-here …` runs ON THE RENDER BOX (WSL): it gets the game's
//!   own Nadeo tokens through the GhostShooter `/nadeotoken` route (Ubisoft's
//!   password login answers 403 for this account), uploads the map — an UPDATE
//!   of the existing record when the uid is already known, a create otherwise
//!   (a second create with the same uid keeps the old collectionName) — puts
//!   the uid into the campaign playlist at the wanted position, reads the
//!   record back, downloads the stored file and compares its md5 with the
//!   local bytes, and optionally plays the stored copy (`--playcheck`) and
//!   screenshots it. HTTP is `curl` (present on the box) run as a subprocess.
//! - `tinyctl publish-map NN --map TINY.Map.Gbx …` runs on the devserver: the
//!   gates (item-check over the items directory when given; a sane header),
//!   the push, `publish-here --detach` over the bridge, the wait, the report.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::wsx::Wsx;

pub const CORE: &str = "https://prod.trackmania.core.nadeo.online";
pub const LIVE: &str = "https://live-services.trackmania.nadeo.live";
pub const STORE: &str = "/mnt/c/Users/vjeux/OpenplanetNext/PluginStorage/GhostShooter";
const BOX_TOOLS: &str = "/home/vjeux/trackmania-tas/tools/target/release";
const STAGE: &str = "/home/vjeux/shoot/_stage";
const POWERSHELL: &str = "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe";
pub const DEFAULT_CLUB: &str = "43788";
pub const DEFAULT_CAMPAIGN: &str = "155555";
pub const DEFAULT_CAMPAIGN_NAME: &str = "Tiny Campaign";

/// First `"key":"value"` in a JSON text — the records here are flat enough.
pub fn json_str(body: &str, key: &str) -> Option<String> {
    let k = format!("\"{key}\":\"");
    let i = body.find(&k)? + k.len();
    let rest = &body[i..];
    let e = rest.find('"')?;
    Some(rest[..e].to_string())
}
pub fn json_strs(body: &str, key: &str) -> Vec<String> {
    let k = format!("\"{key}\":\"");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = body[from..].find(&k) {
        let s = from + i + k.len();
        match body[s..].find('"') {
            Some(e) => {
                out.push(body[s..s + e].to_string());
                from = s + e;
            }
            None => break,
        }
    }
    out
}

/// One HTTP call through curl: (body, status code). A TRANSIENT answer — HTTP 5xx (an nginx "502 Bad Gateway"
/// page from Nadeo's front), 408, 429, or no answer at all — is retried HERE: 3 attempts, 2 s then 5 s apart
/// (15 s after a 429), each retry logged on stderr. curl's own `--retry` is not used any more: on stdout it
/// writes the failed attempt's body BEFORE the good one, so a 502-then-200 came back as "<html>…502…</html>{json}"
/// with code 200 and read as "not JSON" (club-sync run 20261209-172540: an IDENTICAL x4 upload left out of its
/// playlist and the run aborted before its summary). --max-time 600: a stalled PUT (Summer 12's 24-MB update
/// hung 11 min on 2026-09-11) is cut and reported instead of holding the publish queue.
pub(crate) fn curl(args: &[&str]) -> Result<(String, String), String> {
    let url = args.iter().rev().find(|a| a.starts_with("http")).copied().unwrap_or("?");
    let waits = [2u64, 5];
    let mut attempt = 0usize;
    loop {
        let out = Command::new("curl").arg("-s").arg("--max-time").arg("600").arg("-w").arg("\n%{http_code}").args(args).output().map_err(|e| format!("curl: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let (body, code) = match text.rfind('\n') {
            Some(i) => (text[..i].to_string(), text[i + 1..].trim().to_string()),
            None => (text.clone(), String::new()),
        };
        let no_answer = !out.status.success() || code.is_empty() || code == "000";
        let transient = no_answer || code.starts_with('5') || code == "408" || code == "429";
        if transient && attempt < waits.len() {
            let what = if no_answer { format!("no answer (curl {}: {})", out.status, String::from_utf8_lossy(&out.stderr).trim()) } else { format!("HTTP {code} {}", body.lines().find(|l| l.contains("<title>")).unwrap_or("").trim()) };
            let wait = if code == "429" { 15 } else { waits[attempt] };
            eprintln!("  http: {what} from {url} (attempt {}/{}) — retrying in {wait} s", attempt + 1, waits.len() + 1);
            std::thread::sleep(Duration::from_secs(wait));
            attempt += 1;
            continue;
        }
        if !out.status.success() {
            return Err(format!("curl exit {}: {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
        }
        return Ok((body, code));
    }
}

pub fn token(shootctl: &str, aud: &str) -> Result<String, String> {
    let st = Command::new(shootctl).arg("get").arg(format!("/nadeotoken?aud={aud}")).output().map_err(|e| format!("{shootctl}: {e}"))?;
    if !st.status.success() {
        return Err(format!("/nadeotoken?aud={aud}: {}", String::from_utf8_lossy(&st.stderr).trim()));
    }
    // the plugin writes the Authorization header value to a file
    let p = format!("{STORE}/token-{aud}.txt");
    let t0 = Instant::now();
    loop {
        if let Ok(t) = std::fs::read_to_string(&p) {
            let t = t.trim().to_string();
            if t.len() > 20 {
                return Ok(t);
            }
        }
        if t0.elapsed() > Duration::from_secs(20) {
            return Err(format!("{p}: no token written by the plugin — is the game up and logged in?"));
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

pub struct PublishOpts {
    pub map: PathBuf,
    pub name: String,
    pub club: String,
    pub campaign: String,
    pub campaign_name: String,
    pub position: Option<usize>,
    pub playcheck: bool,
    pub outdir: PathBuf,
    pub shootctl: String,
}

pub fn publish_here_cmd(args: &[String]) -> Result<(), String> {
    let f = |k: &str| tmmaps::cli::flag(args, k).map(String::from);
    let opts = PublishOpts {
        map: PathBuf::from(f("--map").ok_or("publish-here needs --map MAP.Map.Gbx")?),
        name: f("--name").ok_or("publish-here needs --name \"Tiny Summer 2026 - NN\"")?,
        club: f("--club").unwrap_or_else(|| DEFAULT_CLUB.into()),
        campaign: f("--campaign").unwrap_or_else(|| DEFAULT_CAMPAIGN.into()),
        campaign_name: f("--campaign-name").unwrap_or_else(|| DEFAULT_CAMPAIGN_NAME.into()),
        position: f("--position").map(|s| s.parse::<usize>().map_err(|_| "--position number")).transpose()?,
        playcheck: tmmaps::cli::has(args, "--playcheck"),
        outdir: PathBuf::from(f("--outdir").unwrap_or_else(|| "/mnt/c/Users/vjeux/tinyshots/publish".into())),
        shootctl: f("--shootctl").unwrap_or_else(|| format!("{BOX_TOOLS}/shootctl")),
    };
    std::fs::create_dir_all(&opts.outdir).map_err(|e| format!("{}: {e}", opts.outdir.display()))?;
    let done = opts.outdir.join("done-publish.txt");
    let _ = std::fs::remove_file(&done);
    if tmmaps::cli::has(args, "--detach") {
        return detach(&opts.outdir);
    }
    let t0 = Instant::now();
    // One game, several drivers: the token route and the playcheck talk to
    // the running game, which answers nothing while another thread's shootset
    // or playshots has it loading a map (Summer 19's first publish died on
    // `/nadeotoken: Resource temporarily unavailable`; 17's and 18's
    // playchecks waited out their 600 s). Hold the same render lock those
    // take — for the TOKENS only (two seconds), unless a playcheck follows:
    // the upload is Nadeo-side and, on a slow link, minutes long (pub4,
    // 2026-09-09: 6–8 min a map at ~60 KB/s), during which the game is idle
    // and every other driver waited on this lock for nothing.
    let owner = format!("publish-{}", o_stem(&opts.map));
    // Tokens the plugin wrote in the last 40 minutes are reused without the
    // lock (nadeo.rs; 2026-09-12: the lock had no queue and the u10s publishes
    // starved behind a lightmap batch) — unless a playcheck follows, which
    // needs the game itself.
    let reuse = if opts.playcheck { None } else { crate::nadeo::fresh_tokens() };
    let res = match reuse {
        Some((core, live)) => {
            println!("tokens: reusing the plugin's files (no render lock taken)");
            publish_here(&opts, &core, &live)
        }
        None => match render_lock(&opts.shootctl, &owner, "acquire", &["--wait", "900"]) {
            Ok(()) => {
                let toks = token(&opts.shootctl, "NadeoServices").and_then(|core| token(&opts.shootctl, "NadeoLiveServices").map(|live| (core, live)));
                if !opts.playcheck {
                    let _ = render_lock(&opts.shootctl, &owner, "release", &[]);
                }
                let r = toks.and_then(|(core, live)| publish_here(&opts, &core, &live));
                if opts.playcheck {
                    let _ = render_lock(&opts.shootctl, &owner, "release", &[]);
                }
                r
            }
            Err(e) => Err(format!("render lock: {e}")),
        },
    };
    let summary = match &res {
        Ok(lines) => format!("OK in {:.0}s\n{}\n", t0.elapsed().as_secs_f64(), lines.join("\n")),
        Err(e) => format!("FAILED after {:.0}s: {e}\n", t0.elapsed().as_secs_f64()),
    };
    print!("{summary}");
    let tmp = opts.outdir.join("done-publish.tmp");
    std::fs::write(&tmp, &summary).and_then(|_| std::fs::rename(&tmp, &done)).map_err(|e| format!("{}: {e}", done.display()))?;
    res.map(|_| ())
}

/// `shootctl lock acquire|release --owner WHO [--wait S]` — the render box's
/// one-driver lock (a directory beside the game; shootset and playshots take
/// the same one). Through the CLI rather than a crate link: the box builds
/// shootctl and tinyctl side by side, and the lock's home is shootctl's.
pub fn render_lock(shootctl: &str, owner: &str, verb: &str, extra: &[&str]) -> Result<(), String> {
    let out = Command::new(shootctl).arg("lock").arg(verb).arg("--owner").arg(owner).args(extra).output().map_err(|e| format!("{shootctl}: {e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if let Some(l) = text.lines().find(|l| l.contains("render lock")) {
        println!("{l}");
    }
    if out.status.success() {
        Ok(())
    } else {
        Err(text.trim().to_string())
    }
}

/// `Tiny19` for `…/Tiny19.Map.Gbx` — the lock owner name.
fn o_stem(map: &Path) -> String {
    map.file_name().and_then(|s| s.to_str()).map(|s| s.split('.').next().unwrap_or(s).to_string()).unwrap_or_else(|| "map".into())
}

fn detach(outdir: &Path) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--detach").collect();
    let log = outdir.join("publish.log");
    let out = std::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let child = Command::new(exe).args(&args).stdin(std::process::Stdio::null()).stdout(out).stderr(err).process_group(0).spawn().map_err(|e| format!("spawn: {e}"))?;
    println!("detached pid {} — log {} — done file {}", child.id(), log.display(), outdir.join("done-publish.txt").display());
    Ok(())
}

fn publish_here(o: &PublishOpts, core: &str, live: &str) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let map = o.map.to_str().ok_or("map path is not utf-8")?;
    let hdr = tmmaps::header::read(map)?;
    let uid = hdr.uid.clone();
    if uid == "-" || uid.is_empty() {
        return Err("the map header has no uid".into());
    }
    let num = |s: &str, what: &str| s.parse::<i64>().map_err(|_| format!("header {what} `{s}` is not a number"));
    let (at, gold, silver, bronze) = (num(&hdr.authortime, "authortime")?, num(&hdr.gold, "gold")?, num(&hdr.silver, "silver")?, num(&hdr.bronze, "bronze")?);
    let envir = if hdr.envir == "-" { "Stadium".to_string() } else { hdr.envir.clone() };
    let md5_local = md5_hex(&std::fs::read(&o.map).map_err(|e| format!("{map}: {e}"))?);
    lines.push(format!("map\t{map}\tuid {uid}\tenvir {envir}\tAT {at}\tmd5 {md5_local}"));

    let auth_core = format!("Authorization: {core}");
    let auth_live = format!("Authorization: {live}");

    // the existing record, if any
    let (rec, code) = curl(&["-H", &auth_core, &format!("{CORE}/maps/?mapUidList={uid}")])?;
    if code != "200" {
        return Err(format!("GET /maps/?mapUidList: HTTP {code} {}", &rec[..rec.len().min(300)]));
    }
    let existing = json_str(&rec, "mapId");
    let me = match json_str(&rec, "author") {
        Some(a) => a,
        None => {
            let (mine, c) = curl(&["-H", &auth_live, &format!("{LIVE}/api/token/club/mine?length=1&offset=0")])?;
            json_str(&mine, "authorAccountId").ok_or_else(|| format!("club/mine: HTTP {c} without authorAccountId: {}", &mine[..mine.len().min(200)]))?
        }
    };
    let params = format!(
        "{{\"isPlayable\":true,\"author\":\"{me}\",\"authorScore\":{at},\"bronzeScore\":{bronze},\"silverScore\":{silver},\"goldScore\":{gold},\"collectionName\":\"{envir}\",\"mapStyle\":\"\",\"mapType\":\"TrackMania\\\\TM_Race\",\"name\":\"{}\",\"mapUid\":\"{uid}\"}}",
        o.name.replace('"', "\\\"")
    );
    let route = match &existing {
        Some(id) => format!("{CORE}/maps/{id}"),
        None => format!("{CORE}/maps/"),
    };
    let (up, code) = curl(&[
        "-H",
        &auth_core,
        "-F",
        &format!("nadeoservices-core-parameters={params};type=application/json"),
        "-F",
        &format!("data=@{map};type=application/octet-stream;filename=\"{}.Map.Gbx\"", o.name.replace('\\', "\\\\").replace('"', "\\\"")),
        &route,
    ])?;
    if !code.starts_with('2') {
        return Err(format!("upload {}: HTTP {code} {}", if existing.is_some() { "(update)" } else { "(create)" }, &up[..up.len().min(400)]));
    }
    let map_id = json_str(&up, "mapId").or(existing.clone()).unwrap_or_default();
    lines.push(format!("upload\t{}\tmapId {map_id}\tas {me}\tHTTP {code}", if existing.is_some() { "update" } else { "create" }));

    // campaign playlist
    let (camp, code) = curl(&["-H", &auth_live, &format!("{LIVE}/api/token/club/{}/campaign/{}", o.club, o.campaign)])?;
    if code != "200" {
        return Err(format!("GET campaign: HTTP {code} {}", &camp[..camp.len().min(300)]));
    }
    let mut uids: Vec<String> = json_strs(&camp, "mapUid").into_iter().filter(|u| *u != uid).collect();
    let pos = o.position.unwrap_or(uids.len()).min(uids.len());
    uids.insert(pos, uid.clone());
    let playlist: Vec<String> = uids.iter().enumerate().map(|(i, u)| format!("{{\"mapUid\":\"{u}\",\"position\":{i}}}")).collect();
    let body = format!("{{\"name\":\"{}\",\"playlist\":[{}]}}", o.campaign_name.replace('"', "\\\""), playlist.join(","));
    let (ed, code) = curl(&["-X", "POST", "-H", &auth_live, "-H", "Content-Type: application/json", "-d", &body, &format!("{LIVE}/api/token/club/{}/campaign/{}/edit", o.club, o.campaign)])?;
    if !code.starts_with('2') {
        return Err(format!("campaign edit: HTTP {code} {}", &ed[..ed.len().min(400)]));
    }
    let in_list = json_strs(&ed, "mapUid").iter().position(|u| *u == uid);
    lines.push(format!("campaign\t{}\t{} maps\tours at position {:?}", o.campaign, json_strs(&ed, "mapUid").len(), in_list));

    // read back: the stored bytes must be ours
    let (rec2, _) = curl(&["-H", &auth_core, &format!("{CORE}/maps/?mapUidList={uid}")])?;
    let file_url = json_str(&rec2, "fileUrl").ok_or("record has no fileUrl after upload")?;
    let back = o.outdir.join(format!("readback-{uid}.Map.Gbx"));
    let (_, code) = curl(&["-L", "-H", &auth_core, "-o", back.to_str().unwrap(), &file_url])?;
    let stored = std::fs::read(&back).map_err(|e| format!("{}: {e}", back.display()))?;
    let md5_stored = md5_hex(&stored);
    lines.push(format!("stored\tHTTP {code}\t{} bytes\tmd5 {md5_stored}\tcollection {}\t{}", stored.len(), json_str(&rec2, "collectionName").unwrap_or_default(), if md5_stored == md5_local { "IDENTICAL" } else { "⚠ DIFFERS FROM LOCAL" }));
    if md5_stored != md5_local {
        return Err(format!("the stored file's md5 {md5_stored} is not the local {md5_local}"));
    }

    if o.playcheck {
        // The upload is done and verified by now: a playcheck that fails
        // (Summer 05 takes ~7 min to load, longer than the wait was) must not
        // hide the upload/campaign/stored lines — it becomes a line of its own.
        match playcheck(o, &auth_core, &file_url, &uid) {
            Ok(line) => lines.push(line),
            Err(e) => lines.push(format!("playcheck\tFAILED\t{e}")),
        }
    }
    Ok(lines)
}

/// Play the copy Nadeo stores (PlayMap on the signed CDN url the core /file
/// route redirects to), wait for the playground, screenshot it.
fn playcheck(o: &PublishOpts, auth_core: &str, file_url: &str, uid: &str) -> Result<String, String> {
    let (cdn, _) = curl(&["-o", "/dev/null", "-w", "%{redirect_url}", "-H", auth_core, file_url])?;
    let cdn = cdn.lines().next().unwrap_or("").trim().to_string();
    if !cdn.starts_with("http") {
        return Err(format!("no CDN redirect for {file_url}: `{cdn}`"));
    }
    // ONE GAME, ONE DRIVER: playcheck loads a map into the live game, so it
    // holds the lock for the whole check. The guard drops at the end of this
    // function, and `tmdrive` exports the token so the `shootctl` children
    // below carry it -- without it the plugin refuses them.
    let _game = tmdrive::acquire(tmdrive::Host::detect(), &format!("playcheck {uid}"))
        .map_err(|e| format!("game lock: {e}"))?;
    let get = |route: &str| -> String {
        Command::new(&o.shootctl).arg("get").arg(route).output().map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string()).unwrap_or_default()
    };
    // back to the menu
    for _ in 0..10 {
        let c = get("/ctx");
        if c.contains("\"ctx\":0") && c.contains("\"dialog\":null") {
            break;
        }
        if c.contains("\"dialog\":null") {
            get("/back");
        } else {
            get("/dismiss");
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    std::fs::write(format!("{STORE}/editmap.txt"), &cdn).map_err(|e| format!("editmap.txt: {e}"))?;
    let pm = get("/playmap?mode=");
    let t0 = Instant::now();
    let mut ctx = String::new();
    // the tiny 05 needs ~7 min from PlayMap to the playground; the others < 1 min
    while t0.elapsed() < Duration::from_secs(600) {
        std::thread::sleep(Duration::from_secs(3));
        ctx = get("/ctx");
        if ctx.contains("\"playground\":true") {
            break;
        }
    }
    if !ctx.contains("\"playground\":true") {
        return Err(format!("playcheck: no playground after {:.0}s; playmap said `{pm}`; ctx {ctx}", t0.elapsed().as_secs_f64()));
    }
    std::thread::sleep(Duration::from_secs(8));
    // THE CAR. A playground that opens is not a map that plays: the tiny 15
    // opened fine for a day with NO vehicle (the baked start gate had no spawn,
    // 2026-09-07) and the playcheck said OK. The player's position over a
    // second of frames (`/carlog`, Car.as) must be somewhere — (0,0,0) is the
    // vehicle-less player. The intro (10 s) is still running at this point, but
    // the car exists during it (the original's stands at its spawn from 0.9 s).
    // A readout that fails to answer is reported, not fatal: the gate is the
    // car's absence, not the plugin's.
    let car = get("/carlog?ms=1200");
    let positions: Vec<[f64; 3]> = car
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() < 5 {
                return None;
            }
            Some([f[2].trim().parse().ok()?, f[3].trim().parse().ok()?, f[4].trim().parse().ok()?])
        })
        .collect();
    let car_note = if positions.is_empty() {
        format!("car readout empty (`{}`)", car.lines().next().unwrap_or("").chars().take(60).collect::<String>())
    } else if positions.iter().all(|p| *p == [0.0; 3]) {
        get("/back");
        return Err(format!("playcheck: NO CAR — the player had no vehicle in {} frames (position 0,0,0): the map has no working start", positions.len()));
    } else {
        let p = positions.iter().find(|p| **p != [0.0; 3]).unwrap();
        format!("car at {:.1},{:.1},{:.1}", p[0], p[1], p[2])
    };
    let shot = o.outdir.join(format!("playcheck-{uid}.png"));
    let win = crate::wsx::to_win(shot.to_str().unwrap()).replace('/', "\\");
    let st = Command::new(POWERSHELL).args(["-ExecutionPolicy", "Bypass", "-File", "C:\\Users\\vjeux\\shotdpi.ps1", &win]).output().map_err(|e| format!("powershell: {e}"))?;
    let size = std::fs::metadata(&shot).map(|m| m.len()).unwrap_or(0);
    get("/back");
    Ok(format!("playcheck\tplayground after {:.0}s\t{car_note}\tscreenshot {} ({size} B, powershell {})", t0.elapsed().as_secs_f64(), shot.display(), st.status))
}

// ---------------------------------------------------------------- devserver

/// `tinyctl publish-map NN [NN…] --tag T [--out-root /tmp] [--playcheck]`: every map
/// of a `tinyctl build … --tag T` run, one after the other — the map, its items
/// directory, the packs of its collection and its NAME (the file's own header
/// name, "Tiny Summer 2026 - 05" / "Tiny Argentina 2026") all derived — with a
/// one-line verdict per map at the end. A failure moves on to the next map.
/// The single-map form (`NN --map F [--items-dir D --paks P] [--name N]`) is
/// unchanged.
pub fn publish_map_cmd(args: &[String]) -> Result<(), String> {
    let f = |k: &str| tmmaps::cli::flag(args, k).map(String::from);
    let nums: Vec<usize> = args.iter().take_while(|a| !a.starts_with("--")).map(|a| a.parse::<usize>().map_err(|_| format!("`{a}` is not a map number"))).collect::<Result<_, _>>()?;
    if nums.is_empty() {
        return Err("publish-map needs NN (the map number, 01..25)".into());
    }
    if let Some(bad) = nums.iter().find(|n| !(1..=25).contains(*n)) {
        return Err(format!("map number {bad} is not in 01..25"));
    }
    let Some(tag) = f("--tag") else {
        if nums.len() != 1 {
            return Err("several map numbers need --tag T (the build directories /tmp/tinyNN/T)".into());
        }
        let line = publish_one(nums[0], args, None)?;
        println!("{line}");
        return Ok(());
    };
    let root = f("--out-root").unwrap_or_else(|| "/tmp".into());
    let mut verdicts: Vec<String> = Vec::new();
    for &n in &nums {
        let dir = PathBuf::from(&root).join(format!("tiny{n:02}")).join(&tag);
        println!("\n===== map {n:02}: {} =====", dir.display());
        let t0 = Instant::now();
        match publish_one(n, args, Some(&dir)) {
            Ok(line) => verdicts.push(format!("{n:02}\tOK\t{:.0}s\t{line}", t0.elapsed().as_secs_f64())),
            Err(e) => {
                eprintln!("map {n:02}: FAILED: {e}");
                verdicts.push(format!("{n:02}\tFAILED\t{:.0}s\t{}", t0.elapsed().as_secs_f64(), e.lines().next().unwrap_or("")));
            }
        }
    }
    println!("\n===== publish-map --tag {tag}: {} maps =====", nums.len());
    for v in &verdicts {
        println!("{v}");
    }
    let failed = verdicts.iter().filter(|v| v.contains("\tFAILED\t")).count();
    if failed > 0 {
        return Err(format!("{failed} of {} maps failed", nums.len()));
    }
    Ok(())
}

/// One map. `build_dir` (the --tag form) derives --map, --items-dir, --paks and
/// --name; the flags still win when given. Returns the one-line verdict
/// (name, uid, mapId, stored md5 verdict, playcheck).
pub fn publish_one(n: usize, args: &[String], build_dir: Option<&Path>) -> Result<String, String> {
    let f = |k: &str| tmmaps::cli::flag(args, k).map(String::from);
    let map = match (f("--map"), build_dir) {
        (Some(m), _) => PathBuf::from(m),
        (None, Some(d)) => d.join(crate::build::built_map_name(args, &format!("{n:02}"))),
        (None, None) => return Err("publish-map needs --map TINY.Map.Gbx (or --tag T)".into()),
    };
    if !map.exists() {
        return Err(format!("{}: no such file", map.display()));
    }
    let hdr0 = tmmaps::header::read(map.to_str().ok_or("map path")?)?;
    let name = match f("--name") {
        Some(nm) => nm,
        None if build_dir.is_some() && !hdr0.name.is_empty() && hdr0.name != "-" => hdr0.name.clone(),
        None => format!("Tiny Summer 2026 - {n:02}"),
    };
    let (items_dir, paks) = match (f("--items-dir"), f("--paks"), build_dir) {
        (Some(d), p, _) => (Some(d), p),
        (None, _, Some(dir)) => {
            let src_dir = f("--src-dir").unwrap_or_else(|| "/tmp/summer2026".into());
            let src = std::fs::read_dir(&src_dir).map_err(|e| format!("{src_dir}: {e}"))?.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.file_name().and_then(|s| s.to_str()).map_or(false, |s| s.starts_with(&format!("{n:02}-")) && s.ends_with(".Map.Gbx"))).ok_or_else(|| format!("{src_dir}: no {n:02}-*.Map.Gbx source"))?;
            let coll = crate::views::collection_of(&tmmaps::map::MapFile::load(&src));
            let paks = crate::build::paks_for(coll)?.join(" ");
            (Some(dir.join("libx").join("Items").to_string_lossy().into_owned()), Some(paks))
        }
        (None, _, None) => (None, None),
    };
    let outdir = PathBuf::from(f("--outdir").unwrap_or_else(|| "/tmp/tiny3".into()));
    std::fs::create_dir_all(&outdir).map_err(|e| format!("{}: {e}", outdir.display()))?;
    let hdr = tmmaps::header::read(map.to_str().ok_or("map path")?)?;
    println!("map {}: name {} uid {} envir {} AT {} validated {} ({} items, {} zip bytes)", map.display(), hdr.name, hdr.uid, hdr.envir, hdr.authortime, hdr.validated, hdr.items, hdr.zip_bytes);
    if hdr.uid == "-" || hdr.authortime == "-" || hdr.envir == "-" {
        return Err("the header lacks uid / authortime / envir — not publishable".into());
    }
    // the uid head says which build this is: `Tin…` a tiny one, `Gia…` a giant
    // one (tmmaps tiny --uid-prefix), `Sam…` a scale-1 rebuild
    let label = label_of_uid(&hdr.uid);
    if label.is_none() && !tmmaps::cli::has(args, "--any-uid") {
        return Err(format!("uid {} does not start with `Tin`, `Gia` or `Sam` — is this a converted map? (--any-uid to publish anyway)", hdr.uid));
    }
    let label = label.unwrap_or("Tiny");
    // gate: item-check over the library items when given (in-process: the
    // same code `mapgeom item-check` runs; prints one line per item)
    if let Some(dir) = items_dir.clone() {
        let mut items: Vec<String> = std::fs::read_dir(&dir).map_err(|e| format!("{dir}: {e}"))?.filter_map(|e| e.ok()).map(|e| e.path().to_string_lossy().into_owned()).filter(|p| p.ends_with(".Item.Gbx")).collect();
        items.sort();
        if items.is_empty() {
            return Err(format!("{dir}: no .Item.Gbx files"));
        }
        let mut rest: Vec<String> = vec!["item-check".into()];
        rest.extend(items.iter().cloned());
        // the material-link rule needs the packs: `--paks "--pak F:KEY …"`
        // like probe (an empty store fails every link as "no .Material.Gbx")
        let paks = paks.clone().ok_or("publish-map --items-dir needs --paks \"--pak FILE:KEY …\" so item-check can resolve the material links (or drop --items-dir)")?;
        let mut open = || {
            let mut store = mapgeom::store::DataStore::empty();
            let toks: Vec<&str> = paks.split_whitespace().collect();
            let mut i = 0;
            while i < toks.len() {
                if toks[i] == "--pak" {
                    if let Some((p, k)) = toks.get(i + 1).and_then(|s| s.rsplit_once(':')) {
                        if let Err(e) = store.add_pak(p, k) {
                            eprintln!("--paks: {p}: {e}");
                        }
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            store
        };
        match mapgeom::static_item::check::run(&rest, &mut open) {
            Ok(()) => println!("item-check: {} items ok", items.len()),
            Err(e) => return Err(format!("item-check refused the library ({e}) — not publishing")),
        }
    } else {
        println!("item-check: skipped (pass --items-dir DIR with the map's baked items to gate on the format rules)");
    }
    // Nadeo's map store takes at most 25 MiB: above it the upload comes back
    // HTTP 400 "data: This is not a valid file." (24 at 26 692 573 B and 25 at
    // 26 755 318 B refused, 09 at 25 263 879 B stored, 2026-09-09 — pub4), and
    // far above it HTTP 413 (35.9 MB). Refuse here, before the push and the
    // lock slice: the fix is a build with a tighter `--lod-pick-min-verts`.
    const NADEO_MAX_BYTES: u64 = 25 * 1024 * 1024;
    let size = std::fs::metadata(&map).map(|m| m.len()).unwrap_or(0);
    if size > NADEO_MAX_BYTES {
        return Err(format!("{}: {size} bytes is over Nadeo's 25 MiB upload cap ({NADEO_MAX_BYTES}) — the store answers HTTP 400 \"not a valid file\"; rebuild with a tighter --lod-pick-min-verts", map.display()));
    }
    let wsx = Wsx::new(args);
    let remote = format!("{STAGE}/{}", box_stage_name(label, n));
    eprintln!("pushing {} → box {remote} …", map.display());
    wsx.push(&map, &remote)?;
    let tinyctl = f("--box-tinyctl").unwrap_or_else(|| format!("{BOX_TOOLS}/tinyctl"));
    let remote_out = format!("/mnt/c/Users/vjeux/tinyshots/{}", box_publish_dir(label, n));
    let mut cmd = format!("{tinyctl} publish-here --detach --map {remote} --name '{}' --club {} --campaign {} --campaign-name '{}' --outdir {remote_out} --position {}", name.replace('\'', ""), f("--club").unwrap_or_else(|| DEFAULT_CLUB.into()), f("--campaign").unwrap_or_else(|| DEFAULT_CAMPAIGN.into()), f("--campaign-name").unwrap_or_else(|| DEFAULT_CAMPAIGN_NAME.into()).replace('\'', ""), f("--position").unwrap_or_else(|| (n - 1).to_string()));
    if tmmaps::cli::has(args, "--playcheck") {
        cmd.push_str(" --playcheck");
    }
    let started = wsx.sh(&cmd)?;
    if wsx.verbose {
        eprintln!("{}", started.trim());
    }
    let done = wsx.wait_done(&format!("{remote_out}/done-publish.txt"), &format!("{remote_out}/publish.log"), Duration::from_secs(1800), "publish")?;
    println!("{}", done.trim());
    if tmmaps::cli::has(args, "--playcheck") {
        let shot = format!("playcheck-{}.png", hdr.uid);
        match wsx.pull(&format!("{remote_out}/{shot}"), &outdir.join(&shot)) {
            Ok(n) => println!("playcheck screenshot: {} ({n} B)", outdir.join(&shot).display()),
            Err(e) => eprintln!("playcheck screenshot: {e}"),
        }
    }
    // the verdict line: name, uid, mapId, stored-bytes verdict, playcheck
    // The done text arrives FLATTENED (wait_done reads it with `tr '\n' ' '`), so the
    // verdict is read from its whitespace tokens, not its lines (2026-09-12).
    let toks: Vec<&str> = done.split_whitespace().collect();
    let after = |k: &str| -> String { toks.iter().position(|t| *t == k).and_then(|i| toks.get(i + 1)).map(|s| format!("{k} {s}")).unwrap_or_else(|| format!("{k} ?")) };
    let pick = |_prefix: &str, k: &str| -> String { after(k) };
    let stored = if done.contains("IDENTICAL") { "stored IDENTICAL" } else { "stored ?" };
    let play = done.find("playcheck").map(|i| done[i..].replace('\t', " ")).unwrap_or_else(|| "playcheck: not run".into());
    let play_short: String = play.chars().take(110).collect();
    let how = toks.iter().position(|t| *t == "upload").and_then(|i| toks.get(i + 1)).unwrap_or(&"?").to_uppercase();
    Ok(format!("{name}\tuid {}\t{}\t{how}\t{}\t{play_short}", hdr.uid, pick("upload", "mapId"), stored))
}

/// Lowercase hex md5 — what `md5sum` prints, so the numbers here can be
/// checked against a shell's by eye.
pub fn md5_hex(data: &[u8]) -> String {
    mapgeom::md5::md5(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// The build a converted map's uid head names: `Tin` → Tiny, `Gia` → Giant,
/// `Sam` → Same (see `build::uid_prefix`); None for any other uid.
pub fn label_of_uid(uid: &str) -> Option<&'static str> {
    if uid.starts_with("Tin") {
        Some("Tiny")
    } else if uid.starts_with("Gia") {
        Some("Giant")
    } else if uid.starts_with("Sam") {
        Some("Same")
    } else {
        None
    }
}

/// The box's staging file for map `n` of a build: `Tiny05.Map.Gbx` (the name
/// every tiny run has used), `Giant05.Map.Gbx` for a giant build — the two runs
/// share the box's `_stage` and must not overwrite each other (2026-09-13).
pub fn box_stage_name(label: &str, n: usize) -> String {
    format!("{label}{n:02}.Map.Gbx")
}

/// The box's publish output directory (under `tinyshots/`) for map `n` of a
/// build: `publish-05` for a tiny build, `publish-giant-05` for a giant one.
pub fn box_publish_dir(label: &str, n: usize) -> String {
    match label {
        "Tiny" => format!("publish-{n:02}"),
        other => format!("publish-{}-{n:02}", other.to_ascii_lowercase()),
    }
}

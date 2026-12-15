//! `tinyctl club-sync` — the Altered BIG Cup sync (2026-12-04; vjeux: "Please create a new club for
//! altered big cup creating tiny, giant 2x and 4x versions of latest granady's cup maps. Do all the
//! ones already there and do the new ones as soon as they release (once a day)").
//!
//! ONE idempotent command, run ON THE WHITESTICK BOX (it builds, bakes, checks and publishes there):
//!
//! ```text
//! TM_SESSION=<agentcloud session id> TM_SESSION_TITLE='Altered BIG Cup sync' \
//!   /home/vjeux/b258/bigcup/bin/tinyctl club-sync --root /home/vjeux/b258/bigcup
//! ```
//!
//! It reads the source campaign (`club-sync.conf`: source club/campaign, our club, the variants), finds
//! the source maps whose variants are not live in our campaigns yet (or whose source file changed since
//! they were built), and for those only: fetch → build (`pipeline`, size ladder) → bake copy
//! (`bake-copies`) → editor lightmap (`lightmap-run`, groups of N maps per game, a REDUCED retry for a
//! crashed bake) → gates (size cap, filetime word, genealogy census) → client start check = a real
//! play-load with frames (`lightmap-run --check-only`) → `publish-batch` (its own gate again, md5
//! readback) → the playlists in source order (a map leaves a playlist only when its source left the source
//! campaign — GranaDy's re-upload of "13 Falls at Nyco's" under a new uid, 2026-12-15 — at most
//! `MAX_RETIRED` sources per run). Every game phase is one
//! `tmdrive run` hold that closes its game and releases the lock; nothing of the game outlives a phase.
//!
//! Nothing new = a no-op (tokens and two reads; exit 0). Anything not shipped = exit 1 with the reason
//! per map. A box another session holds, or a PERSON is using (keyboard, mouse or controller input within
//! `idle_secs`, read by the box's own `inputidle.exe`; a parked game or an open window is not a person),
//! = waited for up to `box_wait_s`, then exit 75.
//!
//! The command STARTS a detached worker (its own session, immune to a dropped bridge) and FOLLOWS its
//! log; running the same command again while a worker runs attaches to it instead of starting a second.
//! `--foreground` runs in-process, `--status` prints the state, `--dry-run` stops after the plan.
//!
//! State (all under --root): `state/{sources,campaigns,maps,checks}.tsv`, `state/running.pid`,
//! `runs/<stamp>/` (log, manifests, reports, summary.tsv, done), `src/`, `build/`, `lit/<tag>/`,
//! `frames/<stamp>/`, `tokens/`, `paks/` (copies of the game's packs, refreshed when they change).

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::publish::LIVE;

/// Nadeo refuses a map over 25 MiB (26 214 400 B); 200 KB of margin (the Giant Fall x4 rule).
const CAP_BYTES: u64 = 26_014_400;
/// A Nadeo access token lives about an hour: the token files are reused under 40 minutes.
const TOKEN_REUSE_S: u64 = 40 * 60;
const GAME_PACKS: &str = "/mnt/c/Program Files (x86)/Steam/steamapps/common/Trackmania/Packs";
const BOX_TOOLS: &str = "/home/vjeux/trackmania-tas/tools/target/release";
const FRAMES_WIN_ROOT: &str = "/mnt/c/Users/vjeux/tinyshots/bigcup";
const EXIT_NOT_SHIPPED: i32 = 1;
const EXIT_BUSY: i32 = 75;

// ------------------------------------------------------------------ configuration

#[derive(Clone, Debug)]
struct Variant {
    tag: String,
    scale: String,
    times_scale: String,
    ceil_secs: bool,
    campaign: String,
    name_format: String,
    prefix: String,
    alias_base: usize,
    tolerance: String,
}

impl Variant {
    fn scale_f(&self) -> f32 {
        self.scale.parse().unwrap_or(0.5)
    }
    fn label(&self) -> &'static str {
        crate::build::variant_label(self.scale_f())
    }
    /// `tmmaps tiny`: the uid head (Tin2 / Gia2 / Gia4) + the source uid without its last 4 bytes.
    fn expected_uid(&self, src_uid: &str) -> Option<String> {
        (src_uid.len() > 4).then(|| format!("{}{}", crate::build::uid_prefix(self.scale_f()), &src_uid[..src_uid.len() - 4]))
    }
    fn file_name(&self, nn: &str) -> String {
        format!("{}-{nn}-{}.Map.Gbx", self.prefix, self.label())
    }
}

struct Config {
    source_club: String,
    source_campaign: String,
    club: String,
    variants: Vec<Variant>,
    max_bytes: u64,
    quality: String,
    group: usize,
    box_allow: Vec<String>,
    idle_secs: f64,
    inputidle: String,
    inputidle_state: String,
    box_wait_s: u64,
    load_wait: String,
    launch_wait: String,
    tmdrive: String,
    shootctl: String,
    plugin: String,
    frame_at_ms: String,
    frame_shots: String,
    /// `drive_ms`: after the static frames each start check holds the accelerator this long and takes
    /// `drive_shots` frames on the way (0 = no drive) — the car leaving the start, over a multilap map's
    /// start/finish line, with the race HUD in the frame (2026-12-09)
    drive_ms: String,
    drive_shots: String,
}

fn load_config(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut kv: BTreeMap<String, String> = BTreeMap::new();
    let mut variants = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let (k, v) = l.split_once('=').ok_or_else(|| format!("{}:{}: `key = value` expected", path.display(), i + 1))?;
        let (k, v) = (k.trim(), v.trim());
        if k == "variant" {
            // tag | scale | times scale [ceil] | campaign name | map name format | file prefix | alias base | start tolerance (m)
            let c: Vec<&str> = v.split('|').map(str::trim).collect();
            if c.len() != 8 {
                return Err(format!("{}:{}: a variant has 8 `|` columns (tag | scale | times [ceil] | campaign | name format | prefix | alias base | tolerance)", path.display(), i + 1));
            }
            let mut t = c[2].split_whitespace();
            let times_scale = t.next().unwrap_or("1").to_string();
            let ceil_secs = t.next() == Some("ceil");
            if c[3].chars().count() > 20 {
                return Err(format!("campaign name `{}` is {} characters: Nadeo refuses names over 20 (name:error-tooLong)", c[3], c[3].chars().count()));
            }
            variants.push(Variant { tag: c[0].into(), scale: c[1].into(), times_scale, ceil_secs, campaign: c[3].into(), name_format: c[4].into(), prefix: c[5].into(), alias_base: c[6].parse().map_err(|_| format!("variant {}: alias base `{}` is not a number", c[0], c[6]))?, tolerance: c[7].into() });
        } else {
            kv.insert(k.to_string(), v.to_string());
        }
    }
    let need = |k: &str| kv.get(k).cloned().ok_or_else(|| format!("{}: `{k} = …` missing", path.display()));
    if variants.is_empty() {
        return Err(format!("{}: no `variant = …` line", path.display()));
    }
    let get = |k: &str, d: &str| kv.get(k).cloned().unwrap_or_else(|| d.to_string());
    Ok(Config {
        source_club: need("source_club")?,
        source_campaign: need("source_campaign")?,
        club: need("club")?,
        variants,
        max_bytes: get("max_bytes", "25600000").parse().map_err(|_| "max_bytes is not a number")?,
        quality: get("quality", "4"),
        group: get("group", "4").parse().unwrap_or(4).max(1),
        box_allow: get("box_allow", "").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        idle_secs: get("idle_secs", "300").parse().unwrap_or(300.0),
        inputidle: get("inputidle", "/mnt/c/Users/vjeux/inputidle.exe"),
        inputidle_state: get("inputidle_state", "C:/Users/vjeux/inputidle-pad.txt"),
        box_wait_s: get("box_wait_s", "21600").parse().unwrap_or(21600),
        load_wait: get("load_wait", "240"),
        launch_wait: get("launch_wait", "420"),
        tmdrive: get("tmdrive", &format!("{BOX_TOOLS}/tmdrive")),
        shootctl: get("shootctl", &format!("{BOX_TOOLS}/shootctl")),
        plugin: get("plugin", crate::nadeo::QUARANTINE_PLUGIN),
        frame_at_ms: get("frame_at_ms", "1000"),
        frame_shots: get("frame_shots", "1"),
        drive_ms: get("drive_ms", "3000"),
        drive_shots: get("drive_shots", "3"),
    })
}

// ------------------------------------------------------------------ small helpers

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `YYYY-MM-DDTHH:MM:SSZ` for unix seconds (civil-from-days, no chrono).
fn utc(t: u64) -> String {
    let t = t as i64;
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400));
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, (secs % 3600) / 60, secs % 60)
}

fn stamp() -> String {
    utc(now_s()).replace(['-', ':'], "").replace('T', "-").trim_end_matches('Z').to_string()
}

fn md5_file(p: &Path) -> String {
    std::fs::read(p).map(|b| mapgeom::md5::md5(&b).iter().map(|x| format!("{x:02x}")).collect()).unwrap_or_else(|_| "-".into())
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => "-".into(),
    }
}

fn one_line(e: &str) -> String {
    e.lines().next().unwrap_or("").replace('\t', " ").chars().take(220).collect()
}

type Row = BTreeMap<String, String>;

fn read_tsv(p: &Path) -> Vec<Row> {
    let text = std::fs::read_to_string(p).unwrap_or_default();
    let mut lines = text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#'));
    let Some(head) = lines.next() else { return Vec::new() };
    let cols: Vec<&str> = head.split('\t').collect();
    lines.map(|l| cols.iter().zip(l.split('\t')).map(|(c, v)| (c.to_string(), v.to_string())).collect()).collect()
}

fn write_tsv(p: &Path, cols: &[&str], rows: &[Row]) -> Result<(), String> {
    let mut out = cols.join("\t") + "\n";
    for r in rows {
        out.push_str(&cols.iter().map(|c| r.get(*c).cloned().unwrap_or_default().replace(['\t', '\n'], " ")).collect::<Vec<_>>().join("\t"));
        out.push('\n');
    }
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, out).and_then(|_| std::fs::rename(&tmp, p)).map_err(|e| format!("{}: {e}", p.display()))
}

fn sv(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

// ------------------------------------------------------------------ the job table

#[derive(Clone, Debug)]
struct Src {
    pos: usize,
    idx: usize,
    uid: String,
    name: String,
    timestamp: String,
    file_url: String,
    file: PathBuf,
    md5: String,
}

impl Src {
    fn nn(&self) -> String {
        format!("{:02}", self.idx)
    }
}

#[derive(Clone, Debug, Default)]
struct Job {
    src: usize,
    v: usize,
    uid: String,
    why: String,
    keep_zone: bool,
    shipped: PathBuf,
    copy: PathBuf,
    lit: PathBuf,
    name: String,
    lightmap: String,
    start: String,
    start_row: String,
    census: String,
    laps: String,
    filetime: String,
    bytes: u64,
    md5: String,
    publish: String,
    map_id: String,
    fail: Option<String>,
    reused: bool,
}

struct Ctx {
    cfg: Config,
    root: PathBuf,
    run: PathBuf,
    stamp: String,
    exe: String,
    only: Option<BTreeSet<String>>,
    only_variants: Option<BTreeSet<String>>,
    dry_run: bool,
    no_publish: bool,
    /// When this run's own synthetic input last ended: a start check's DRIVE presses the accelerator with
    /// keybd_event, which resets the box's last-input clock exactly like a person would — without this the
    /// idle gate waited 300 s after every drive for "a person at the PC" that was us (2026-12-09). Input no
    /// newer than this instant is ours; anything after it is a person's.
    own_input: std::cell::Cell<Option<Instant>>,
}

impl Ctx {
    fn p(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
    fn log(&self, msg: &str) {
        println!("[{}] {msg}", &utc(now_s())[11..19]);
        let _ = std::io::stdout().flush();
    }
}

// ------------------------------------------------------------------ entry: start / attach / worker

pub fn cmd(args: &[String]) -> Result<(), String> {
    let f = |k: &str| tmmaps::cli::flag(args, k).map(String::from);
    let root = PathBuf::from(f("--root").unwrap_or_else(|| "/home/vjeux/b258/bigcup".into()));
    let pidfile = root.join("state").join("running.pid");
    if tmmaps::cli::has(args, "--status") {
        return status(&root);
    }
    if std::env::var("TM_SESSION").map(|v| v.trim().is_empty()).unwrap_or(true) {
        return Err("club-sync needs TM_SESSION=<your agentcloud session id> and TM_SESSION_TITLE='…' in the environment (the game lock is held in a session's name)".into());
    }
    if tmmaps::cli::has(args, "--worker") || tmmaps::cli::has(args, "--foreground") {
        let code = worker(args, &root);
        if tmmaps::cli::has(args, "--worker") {
            std::process::exit(code);
        }
        return if code == 0 { Ok(()) } else { Err(format!("club-sync exit {code}")) };
    }
    std::fs::create_dir_all(root.join("state")).map_err(|e| format!("{}: {e}", root.display()))?;
    // a worker already running: attach to it (never a second run)
    if let Some((pid, run)) = running(&pidfile) {
        println!("club-sync: a run is in progress (pid {pid}, {}) — following it", run.display());
        let code = attach(&run, pid);
        std::process::exit(code);
    }
    let st = stamp();
    let run = root.join("runs").join(&st);
    std::fs::create_dir_all(&run).map_err(|e| format!("{}: {e}", run.display()))?;
    let log = run.join("club-sync.log");
    let out = std::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut wargs: Vec<String> = std::env::args().skip(1).collect();
    wargs.push("--worker".into());
    wargs.push("--run-dir".into());
    wargs.push(run.display().to_string());
    let mut c = Command::new(&exe);
    c.args(&wargs).stdin(std::process::Stdio::null()).stdout(out).stderr(err);
    // its own session: a dropped bridge (SIGHUP to the caller's group) does not touch the worker
    unsafe {
        use std::os::unix::process::CommandExt;
        c.pre_exec(|| {
            libc::setsid();
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            Ok(())
        });
    }
    let child = c.spawn().map_err(|e| format!("spawn worker: {e}"))?;
    std::fs::write(&pidfile, format!("{}\t{}\n", child.id(), run.display())).map_err(|e| format!("{}: {e}", pidfile.display()))?;
    println!("club-sync: worker pid {} — run {} — log {}", child.id(), run.display(), log.display());
    let code = attach(&run, child.id());
    std::process::exit(code);
}

fn pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists() && std::fs::read_to_string(format!("/proc/{pid}/cmdline")).map(|c| c.contains("club-sync")).unwrap_or(false)
}

fn running(pidfile: &Path) -> Option<(u32, PathBuf)> {
    let t = std::fs::read_to_string(pidfile).ok()?;
    let (pid, run) = t.trim().split_once('\t')?;
    let pid: u32 = pid.parse().ok()?;
    pid_alive(pid).then(|| (pid, PathBuf::from(run)))
}

/// Follow a worker's log until its done file appears; its exit code is ours.
fn attach(run: &Path, pid: u32) -> i32 {
    let log = run.join("club-sync.log");
    let done = run.join("done");
    let mut pos = 0u64;
    let mut dead_since: Option<Instant> = None;
    loop {
        if let Ok(mut fh) = std::fs::File::open(&log) {
            if fh.seek(SeekFrom::Start(pos)).is_ok() {
                let mut buf = Vec::new();
                if fh.read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                    pos += buf.len() as u64;
                    let _ = std::io::stdout().write_all(&buf);
                    let _ = std::io::stdout().flush();
                }
            }
        }
        if let Ok(d) = std::fs::read_to_string(&done) {
            return d.lines().next().and_then(|l| l.trim().strip_prefix("exit ")).and_then(|c| c.trim().parse().ok()).unwrap_or(EXIT_NOT_SHIPPED);
        }
        if !pid_alive(pid) {
            // give the last write a moment, then call it
            let t = dead_since.get_or_insert_with(Instant::now);
            if t.elapsed() > Duration::from_secs(5) {
                println!("club-sync: the worker (pid {pid}) is gone without a done file — see {}", log.display());
                return EXIT_NOT_SHIPPED;
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn status(root: &Path) -> Result<(), String> {
    match running(&root.join("state").join("running.pid")) {
        Some((pid, run)) => println!("RUNNING pid {pid} — {}", run.display()),
        None => println!("idle (no worker running)"),
    }
    let last = root.join("state").join("last-run.txt");
    match std::fs::read_to_string(&last) {
        Ok(t) => print!("{t}"),
        Err(_) => println!("no run finished yet ({} absent)", last.display()),
    }
    Ok(())
}

fn worker(args: &[String], root: &Path) -> i32 {
    let f = |k: &str| tmmaps::cli::flag(args, k).map(String::from);
    let run = f("--run-dir").map(PathBuf::from).unwrap_or_else(|| root.join("runs").join(stamp()));
    let _ = std::fs::create_dir_all(&run);
    let st = run.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(stamp);
    let code = match load_config(&f("--config").map(PathBuf::from).unwrap_or_else(|| root.join("club-sync.conf"))) {
        Err(e) => {
            println!("club-sync: configuration: {e}");
            EXIT_NOT_SHIPPED
        }
        Ok(cfg) => {
            let split = |k: &str| f(k).map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<BTreeSet<_>>());
            let ctx = Ctx { cfg, root: root.to_path_buf(), run: run.clone(), stamp: st, exe: std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "tinyctl".into()), only: split("--only").map(|s| s.into_iter().map(|n| format!("{:02}", n.parse::<usize>().unwrap_or(0))).collect()), only_variants: split("--variants"), dry_run: tmmaps::cli::has(args, "--dry-run"), no_publish: tmmaps::cli::has(args, "--no-publish"), own_input: std::cell::Cell::new(None) };
            match work(&ctx) {
                Ok(c) => c,
                Err(e) if e.starts_with("BUSY") => {
                    ctx.log(&format!("{e}"));
                    let _ = std::fs::write(ctx.p("state/last-run.txt"), format!("run {} at {}: BOX BUSY — nothing was changed after the wait\n  {e}\n", ctx.stamp, utc(now_s())));
                    EXIT_BUSY
                }
                Err(e) => {
                    ctx.log(&format!("FAILED: {e}"));
                    let _ = std::fs::write(ctx.p("state/last-run.txt"), format!("run {} at {}: FAILED before the summary: {}\n", ctx.stamp, utc(now_s()), one_line(&e)));
                    EXIT_NOT_SHIPPED
                }
            }
        }
    };
    // the box as we found it: our phases close their games and release their holds; say so
    let tm = tmdrive_status(&format!("{BOX_TOOLS}/tmdrive"));
    let pids = crate::nadeo::game_pids().map(|p| format!("{p:?}")).unwrap_or_else(|e| e);
    println!("[{}] box at exit: lock {} | Trackmania pids {pids}", &utc(now_s())[11..19], tm.1);
    let _ = std::fs::write(run.join("done"), format!("exit {code}\n"));
    let pidfile = root.join("state").join("running.pid");
    if std::fs::read_to_string(&pidfile).map(|t| t.starts_with(&format!("{}\t", std::process::id()))).unwrap_or(false) {
        let _ = std::fs::remove_file(&pidfile);
    }
    code
}

// ------------------------------------------------------------------ the box

/// (free, first line of `tmdrive status`): exit 0 = FREE or reclaimable, 1 = a live hold.
fn tmdrive_status(tmdrive: &str) -> (bool, String) {
    match Command::new(tmdrive).arg("status").output() {
        Ok(o) => (o.status.success(), String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("?").trim().to_string()),
        Err(e) => (false, format!("{tmdrive}: {e}")),
    }
}

/// The box free for a launch — vjeux's INPUT RULE (2026-10-04/05, 2026-10-19, and 2026-12-15: "We built an
/// entire system so if the box is idle even if minecraft is up, we can take over"). Busy means:
/// - a PERSON: keyboard, mouse or controller input within `idle_secs`, as the box's own `inputidle.exe`
///   reads it (this run's own drive keypresses are discounted);
/// - another session's live tmdrive hold (agents take turns);
/// - a Trackmania.exe that is not this run's (a second game cannot run beside it; his is never killed).
///
/// A parked game or an open window is INFORMATION, never a veto: Minecraft sat idle on the box through the
/// whole 2 h waits of Dec 13 and Dec 14 (no input in any reading), and the old window census held both runs.
/// Returns (why the box is busy, what is open on it when it is free).
fn box_reasons(ctx: &Ctx) -> (Vec<String>, String) {
    let mut why = Vec::new();
    let (free, line) = tmdrive_status(&ctx.cfg.tmdrive);
    if !free {
        why.push(format!("lock held: {line}"));
    }
    match crate::nadeo::game_pids() {
        Ok(p) if !p.is_empty() => why.push(format!("a Trackmania is running (pids {p:?}) that is not this run's")),
        Ok(_) => {}
        Err(e) => why.push(format!("process probe failed: {e}")),
    }
    match crate::boxgate::input_reading(&ctx.cfg.inputidle, &ctx.cfg.inputidle_state, ctx.cfg.idle_secs) {
        Ok(r) if r.free => {}
        Ok(r) => {
            // our own drive's keypresses are not a person: keyboard/mouse input no newer than the end of our
            // last check phase (idle age ≥ the time since then, 3 s of slack), with no pad input and no
            // pointer or foreground change in the reading, is discounted
            let ours = !r.pad_busy && !r.moved && r.kbm_idle_s.zip(ctx.own_input.get()).map(|(idle, t)| idle + 3.0 >= t.elapsed().as_secs_f64()).unwrap_or(false);
            if !ours {
                why.push(format!("a person at the PC ({:.0} s of quiet wanted): {}", ctx.cfg.idle_secs, r.line));
            }
        }
        Err(e) => why.push(format!("input check failed (an unknown box is never ours to take): {e}")),
    }
    let mut open = String::new();
    if why.is_empty() {
        if let Ok(c) = crate::boxgate::census(&ctx.cfg.box_allow) {
            let mut apps: Vec<String> = c.foreign.clone();
            apps.extend(c.windows.iter().map(|(p, t)| format!("{p} ({t})")));
            open = apps.join(", ");
        }
    }
    (why, open)
}

fn wait_for_box(ctx: &Ctx, what: &str) -> Result<(), String> {
    let t0 = Instant::now();
    let mut last = String::new();
    loop {
        let (why, _) = box_reasons(ctx);
        if why.is_empty() {
            // free twice, 20 s apart (a session releasing between two loads is not free)
            std::thread::sleep(Duration::from_secs(20));
            let (again, open) = box_reasons(ctx);
            if again.is_empty() {
                if open.is_empty() {
                    ctx.log(&format!("box free for {what}"));
                } else {
                    ctx.log(&format!("box free for {what}: nobody's input for {:.0} s — taking over (open but idle: {open})", ctx.cfg.idle_secs));
                }
                return Ok(());
            }
            continue;
        }
        let line = why.join("; ");
        if line != last {
            ctx.log(&format!("box busy before {what}: {line} — waiting (up to {} s)", ctx.cfg.box_wait_s));
            last = line.clone();
        }
        if t0.elapsed().as_secs() > ctx.cfg.box_wait_s {
            return Err(format!("BUSY: the box was not free for {what} within {} s: {line}", ctx.cfg.box_wait_s));
        }
        std::thread::sleep(Duration::from_secs(60));
    }
}

// ------------------------------------------------------------------ packs, tokens, Nadeo reads

/// `paks/` = copies of the game's packs on the box's Linux disk (a build reads Stadium.pak several times;
/// through /mnt/c each read is slow), refreshed whenever the game's file changes size or date.
fn sync_paks(ctx: &Ctx) -> Result<(), String> {
    let dir = ctx.p("paks");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for name in ["Stadium.pak", "BlueBay.pak", "GreenCoast.pak", "RedIsland.pak", "WhiteShore.pak"] {
        let src = Path::new(GAME_PACKS).join(name);
        let dst = dir.join(name);
        let Ok(sm) = std::fs::metadata(&src) else {
            if name == "Stadium.pak" {
                return Err(format!("{}: the game's Stadium pack is missing", src.display()));
            }
            continue;
        };
        let same = std::fs::metadata(&dst).map(|dm| dm.len() == sm.len() && dm.modified().ok() >= sm.modified().ok()).unwrap_or(false);
        if !same {
            let t0 = Instant::now();
            let tmp = dir.join(format!("{name}.tmp"));
            std::fs::copy(&src, &tmp).and_then(|_| std::fs::rename(&tmp, &dst)).map_err(|e| format!("{name}: {e}"))?;
            ctx.log(&format!("pack {name} refreshed from the game ({} B, {:.0} s)", sm.len(), t0.elapsed().as_secs_f64()));
        }
    }
    std::env::set_var("TINY_PAK_DIR", &dir);
    Ok(())
}

struct Tokens {
    core: String,
    live: String,
}

fn tokens_valid(dir: &Path) -> Option<Tokens> {
    let (core, live) = crate::nadeo::tokens_from_dir(dir).ok()?;
    let age = std::fs::metadata(dir.join("token-NadeoLiveServices.txt")).ok()?.modified().ok()?.elapsed().ok()?.as_secs();
    if age > TOKEN_REUSE_S {
        return None;
    }
    let v = crate::nadeo::get_json(&format!("Authorization: {live}"), &format!("{LIVE}/api/token/club/mine?length=1&offset=0")).ok()?;
    v.get("clubList").is_some().then_some(Tokens { core, live })
}

/// Young valid token files, else ONE `tmdrive run` hold around `tinyctl token-mint` (the game launched,
/// the tokens read, the game closed, the lock released).
fn ensure_tokens(ctx: &Ctx) -> Result<Tokens, String> {
    let dir = ctx.p("tokens");
    if let Some(t) = tokens_valid(&dir) {
        ctx.log("tokens: the token files are young and valid — reused");
        return Ok(t);
    }
    wait_for_box(ctx, "the token mint")?;
    ctx.log("tokens: minting (tmdrive run → token-mint; the game opens for ~1 min)");
    let st = Command::new(&ctx.cfg.tmdrive)
        .args(["run", "--wait", &ctx.cfg.box_wait_s.to_string(), "--purpose", &format!("Altered BIG Cup sync {}: Nadeo token mint", ctx.stamp), "--", &ctx.exe, "token-mint", "--outdir", &dir.display().to_string(), "--shootctl", &ctx.cfg.shootctl, "--stage-plugin", &ctx.cfg.plugin, "--timeout", &ctx.cfg.launch_wait])
        .status()
        .map_err(|e| format!("{}: {e}", ctx.cfg.tmdrive))?;
    if st.code() == Some(75) {
        return Err("BUSY: tmdrive refused the hold for the token mint (another session holds the game)".into());
    }
    if !st.success() {
        return Err(format!("token mint failed ({st}) — see the log above"));
    }
    tokens_valid(&dir).ok_or_else(|| "freshly minted tokens do not validate (club/mine)".to_string())
}

/// The source campaign in playlist order; each source keeps the index it got when first seen
/// (`state/sources.tsv`): file names and item-name ranges never move when the playlist does.
fn read_source(ctx: &Ctx, t: &Tokens) -> Result<Vec<Src>, String> {
    let auth_live = format!("Authorization: {}", t.live);
    let v = crate::nadeo::get_json(&auth_live, &format!("{LIVE}/api/token/club/{}/campaign/{}", ctx.cfg.source_club, ctx.cfg.source_campaign))?;
    let _ = std::fs::write(ctx.run.join("source-campaign.json"), serde_json::to_string_pretty(&v).unwrap_or_default());
    let inner = v.get("campaign").cloned().unwrap_or(Value::Null);
    let mut pl: Vec<(u64, String)> = inner.get("playlist").and_then(|l| l.as_array()).map(|a| a.iter().map(|e| (e.get("position").and_then(|p| p.as_u64()).unwrap_or(0), s(e, "mapUid"))).collect()).unwrap_or_default();
    pl.sort();
    if pl.is_empty() {
        return Err(format!("source campaign {} has an empty playlist (answer: {})", ctx.cfg.source_campaign, serde_json::to_string(&v).unwrap_or_default().chars().take(200).collect::<String>()));
    }
    let uids: Vec<String> = pl.iter().map(|(_, u)| u.clone()).collect();
    let recs = crate::nadeo::core_records(&format!("Authorization: {}", t.core), &uids)?;
    let _ = std::fs::write(ctx.run.join("source-maps.json"), serde_json::to_string_pretty(&Value::Array(recs.clone())).unwrap_or_default());
    let idx_path = ctx.p("state/sources.tsv");
    let mut idx_rows = read_tsv(&idx_path);
    let mut next = idx_rows.iter().filter_map(|r| r.get("idx").and_then(|i| i.parse::<usize>().ok())).max().unwrap_or(0) + 1;
    let mut out = Vec::new();
    for (pos, uid) in &pl {
        let rec = recs.iter().find(|r| s(r, "mapUid") == *uid).cloned().unwrap_or(Value::Null);
        let name = s(&rec, "name");
        let idx = match idx_rows.iter().find(|r| r.get("uid") == Some(uid)).and_then(|r| r.get("idx").and_then(|i| i.parse::<usize>().ok())) {
            Some(i) => i,
            None => {
                let i = next;
                next += 1;
                idx_rows.push([("idx", format!("{i:02}")), ("uid", uid.clone()), ("name", name.clone()), ("first_seen", utc(now_s()))].into_iter().map(|(k, v)| (k.to_string(), v)).collect());
                i
            }
        };
        let file = ctx.p("src").join(format!("{idx:02}-{}.Map.Gbx", crate::nadeo::file_safe_name(&name)));
        out.push(Src { pos: *pos as usize, idx, uid: uid.clone(), name, timestamp: s(&rec, "timestamp"), file_url: s(&rec, "fileUrl"), md5: if file.exists() { md5_file(&file) } else { "-".into() }, file });
    }
    write_tsv(&idx_path, &["idx", "uid", "name", "first_seen"], &idx_rows)?;
    Ok(out)
}

/// Our campaign per variant: the id in `state/campaigns.tsv`, else the club's activity of that name,
/// else created (activated + published) — never two campaigns of one name.
fn ensure_campaigns(ctx: &Ctx, t: &Tokens) -> Result<Vec<String>, String> {
    let auth_live = format!("Authorization: {}", t.live);
    let path = ctx.p("state/campaigns.tsv");
    let mut rows = read_tsv(&path);
    let mut acts: Option<Vec<Value>> = None;
    let mut ids = Vec::new();
    for v in &ctx.cfg.variants {
        if let Some(id) = rows.iter().find(|r| r.get("tag") == Some(&v.tag)).and_then(|r| r.get("campaign_id").cloned()) {
            ids.push(id);
            continue;
        }
        if acts.is_none() {
            let a = crate::nadeo::get_json(&auth_live, &format!("{LIVE}/api/token/club/{}/activity?length=100&offset=0", ctx.cfg.club))?;
            acts = Some(a.get("activityList").and_then(|l| l.as_array()).cloned().unwrap_or_default());
        }
        let found = acts.as_ref().unwrap().iter().find(|a| s(a, "name") == v.campaign && s(a, "campaignId") != "-" && s(a, "campaignId") != "0").map(|a| (s(a, "campaignId"), s(a, "id")));
        let (id, act) = match found {
            Some(x) => {
                ctx.log(&format!("campaign {} = {} (found in the club's activities)", v.campaign, x.0));
                x
            }
            None if ctx.dry_run => {
                ctx.log(&format!("campaign {} does not exist yet (dry run: not created)", v.campaign));
                ids.push(String::new());
                continue;
            }
            None => {
                let x = crate::nadeo::campaign_create(&auth_live, &ctx.cfg.club, &v.campaign)?;
                ctx.log(&format!("campaign {} CREATED = {} (activity {}, activated + public)", v.campaign, x.0, x.1));
                x
            }
        };
        rows.push([("tag", v.tag.clone()), ("campaign_id", id.clone()), ("activity_id", act), ("name", v.campaign.clone())].into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        ids.push(id);
    }
    write_tsv(&path, &["tag", "campaign_id", "activity_id", "name"], &rows)?;
    Ok(ids)
}

// ------------------------------------------------------------------ the work

fn work(ctx: &Ctx) -> Result<i32, String> {
    let cfg = &ctx.cfg;
    ctx.log(&format!("club-sync {} — source club {} campaign {} → club {} ({} variants); root {}", ctx.stamp, cfg.source_club, cfg.source_campaign, cfg.club, cfg.variants.len(), ctx.root.display()));
    for d in ["state", "src", "build", "lit", "frames", "tokens"] {
        std::fs::create_dir_all(ctx.p(d)).map_err(|e| format!("{d}: {e}"))?;
    }
    sync_paks(ctx)?;
    let tok = ensure_tokens(ctx)?;
    let srcs = read_source(ctx, &tok)?;
    ctx.log(&format!("source: {} maps — {}", srcs.len(), srcs.iter().map(|s| format!("#{} = {} {}", s.pos + 1, s.nn(), s.name)).collect::<Vec<_>>().join(" · ")));
    let camps = ensure_campaigns(ctx, &tok)?;
    let auth_live = format!("Authorization: {}", tok.live);
    let mut playlists: Vec<Vec<String>> = Vec::new();
    for (vi, v) in cfg.variants.iter().enumerate() {
        let pl = if camps[vi].is_empty() { Vec::new() } else { crate::nadeo::campaign_playlist(&auth_live, &cfg.club, &camps[vi])? };
        ctx.log(&format!("campaign {} ({}): {} maps live", v.campaign, camps[vi], pl.len()));
        playlists.push(pl);
    }
    // sources seen before that the source campaign no longer holds: their variants leave our playlists
    // (not on --dry-run / --no-publish, which change nothing on Nadeo)
    let retired = retired_sources(ctx, &srcs, ctx.dry_run || ctx.no_publish);
    // the plan
    let state_path = ctx.p("state/maps.tsv");
    let mut state = read_tsv(&state_path);
    let mut jobs: Vec<Job> = Vec::new();
    for (si, src) in srcs.iter().enumerate() {
        if ctx.only.as_ref().map(|o| !o.contains(&src.nn())).unwrap_or(false) {
            continue;
        }
        for (vi, v) in cfg.variants.iter().enumerate() {
            if ctx.only_variants.as_ref().map(|o| !o.contains(&v.tag)).unwrap_or(false) {
                continue;
            }
            let Some(uid) = v.expected_uid(&src.uid) else {
                jobs.push(Job { src: si, v: vi, why: "new".into(), fail: Some(format!("source uid `{}` too short to derive a uid", src.uid)), ..Default::default() });
                continue;
            };
            let live = playlists[vi].contains(&uid);
            let row = state.iter().find(|r| r.get("uid") == Some(&uid));
            let why = if !live {
                Some("new".to_string())
            } else if row.map(|r| r.get("md5").map(|m| m.is_empty()).unwrap_or(true)).unwrap_or(true) {
                // live, but this tool holds no record of it: an earlier run stopped between the upload and the
                // state write (20261209-172540, a Nadeo 502 in the playlist step). Without the record a later
                // source update would go unseen and the summary has nothing to show — so the map goes through
                // again: its lit file and start check are reused by md5, the upload updates the same record.
                Some("live but unrecorded (an earlier run stopped before its state write)".to_string())
            } else {
                match row.and_then(|r| r.get("src_timestamp")).filter(|t| !t.is_empty() && t.as_str() != "-") {
                    Some(ts) if *ts != src.timestamp => Some(format!("source updated ({ts} → {})", src.timestamp)),
                    _ => None,
                }
            };
            if let Some(why) = why {
                jobs.push(Job { src: si, v: vi, uid, why, ..Default::default() });
            }
        }
    }
    if jobs.is_empty() {
        ctx.log("NOTHING NEW: every source map's variants are live and current — no-op");
        // the playlist step still runs: a source that left the source campaign (a re-upload under a new
        // uid, 2026-12-15) must leave our playlists even on a day with nothing to build
        let finals = if ctx.dry_run {
            playlists.clone()
        } else {
            let (fins, errs) = sync_playlists(ctx, &srcs, &camps, &playlists, &retired);
            if errs.iter().any(|e| e.is_some()) {
                // the summary keeps the start-of-run playlist of a variant whose step failed; the exit says so
                let finals: Vec<Vec<String>> = fins.into_iter().zip(errs.iter()).enumerate().map(|(vi, (f, e))| if e.is_some() { playlists[vi].clone() } else { f }).collect();
                let summary = summarize(ctx, &srcs, &camps, &finals, &[], &state, &retired);
                let _ = std::fs::write(ctx.p("state/last-run.txt"), &summary);
                print!("{summary}");
                ctx.log("playlist step FAILED for a campaign (see above) — exit 1; the next run retries it");
                return Ok(EXIT_NOT_SHIPPED);
            }
            fins
        };
        let summary = summarize(ctx, &srcs, &camps, &finals, &[], &state, &retired);
        let _ = std::fs::write(ctx.p("state/last-run.txt"), &summary);
        print!("{summary}");
        return Ok(0);
    }
    ctx.log(&format!("{} variant map(s) to make: {}", jobs.len(), jobs.iter().map(|j| format!("{} {} ({})", srcs[j.src].nn(), cfg.variants[j.v].tag, j.why)).collect::<Vec<_>>().join(", ")));
    if ctx.dry_run {
        ctx.log("dry run: stopping before the fetch");
        return Ok(0);
    }
    let mut srcs = srcs;
    fetch_sources(ctx, &tok, &mut srcs, &mut jobs);
    build_all(ctx, &srcs, &mut jobs);
    bake_all(ctx, &srcs, &mut jobs)?;
    gate_all(ctx, &srcs, &mut jobs);
    check_all(ctx, &srcs, &mut jobs)?;
    if ctx.no_publish {
        ctx.log("--no-publish: stopping before the upload");
        for j in jobs.iter_mut().filter(|j| j.fail.is_none()) {
            j.publish = "not published (--no-publish)".into();
            j.fail = Some("not published (--no-publish)".into());
        }
    } else {
        publish_all(ctx, &srcs, &camps, &mut jobs)?;
    }
    let (finals, playlist_err) = sync_playlists(ctx, &srcs, &camps, &playlists, &retired);
    for j in jobs.iter_mut() {
        if j.fail.is_none() {
            if let Some(e) = &playlist_err[j.v] {
                j.fail = Some(format!("uploaded ({}) but the playlist could not be verified: {e} — rerun", j.publish));
            }
        }
        if j.fail.is_none() && !finals[j.v].contains(&j.uid) {
            j.fail = Some(format!("uploaded but NOT in the campaign playlist ({})", j.publish));
        }
        if j.fail.is_none() && !j.publish.starts_with("IDENTICAL") {
            j.fail = Some(format!("md5 readback: {}", j.publish));
        }
    }
    // state
    for j in &jobs {
        let src = &srcs[j.src];
        let v = &cfg.variants[j.v];
        let ok = j.fail.is_none();
        let mut r: Row = state.iter().find(|r| r.get("uid") == Some(&j.uid)).cloned().unwrap_or_default();
        if ok || r.is_empty() {
            for (k, val) in [("idx", src.nn()), ("src_uid", src.uid.clone()), ("src_name", src.name.clone()), ("variant", v.tag.clone()), ("uid", j.uid.clone())] {
                r.insert(k.into(), val);
            }
        }
        if ok {
            for (k, val) in [("src_timestamp", src.timestamp.clone()), ("src_md5", src.md5.clone()), ("name", j.name.clone()), ("status", "live".into()), ("file", j.lit.display().to_string()), ("bytes", j.bytes.to_string()), ("md5", j.md5.clone()), ("lightmap", j.lightmap.clone()), ("start", j.start.clone()), ("census", j.census.clone()), ("laps", j.laps.clone()), ("filetime", j.filetime.clone()), ("publish", j.publish.clone()), ("map_id", j.map_id.clone()), ("run", ctx.stamp.clone()), ("note", j.why.clone())] {
                r.insert(k.into(), val);
            }
        } else {
            r.insert("last_failure".into(), format!("{} {}", ctx.stamp, j.fail.clone().unwrap_or_default()));
            if !r.contains_key("status") || r.get("status").map(|s| s.is_empty()).unwrap_or(true) {
                r.insert("status".into(), "not shipped".into());
            }
        }
        state.retain(|x| x.get("uid") != Some(&j.uid));
        state.push(r);
    }
    state.sort_by(|a, b| (a.get("idx"), a.get("variant")).cmp(&(b.get("idx"), b.get("variant"))));
    write_tsv(&state_path, &["idx", "src_uid", "src_name", "src_timestamp", "src_md5", "variant", "uid", "name", "status", "file", "bytes", "md5", "lightmap", "start", "census", "laps", "filetime", "publish", "map_id", "run", "note", "last_failure"], &state)?;
    let summary = summarize(ctx, &srcs, &camps, &finals, &jobs, &state, &retired);
    let _ = std::fs::write(ctx.p("state/last-run.txt"), &summary);
    let _ = std::fs::write(ctx.run.join("summary.txt"), &summary);
    print!("{summary}");
    let bad = jobs.iter().filter(|j| j.fail.is_some()).count();
    Ok(if bad == 0 { 0 } else { EXIT_NOT_SHIPPED })
}

/// At most this many sources may leave the source campaign in one run; more reads as a bad source answer
/// (a truncated playlist), and nothing is retired.
const MAX_RETIRED: usize = 2;

/// Sources seen before (`state/sources.tsv`) that the source campaign no longer holds: (idx, uid, name).
/// GranaDy re-uploaded "13 Falls at Nyco's" on 2026-12-15: a new uid at the old position, the old uid gone
/// from his playlist. Mirroring him means our variants of the old uid leave our playlists too (the map
/// records stay on Nadeo). `dry` (--dry-run / --no-publish) only reports them.
fn retired_sources(ctx: &Ctx, srcs: &[Src], dry: bool) -> Vec<(String, String, String)> {
    let gone: Vec<(String, String, String)> = read_tsv(&ctx.p("state/sources.tsv"))
        .iter()
        .filter_map(|r| {
            let uid = r.get("uid")?;
            (!uid.is_empty() && !srcs.iter().any(|s| &s.uid == uid)).then(|| (r.get("idx").cloned().unwrap_or_default(), uid.clone(), r.get("name").cloned().unwrap_or_default()))
        })
        .collect();
    let list = gone.iter().map(|(i, u, n)| format!("{i} {n} ({u})")).collect::<Vec<_>>().join(", ");
    if gone.len() > MAX_RETIRED {
        ctx.log(&format!("WARNING: the source campaign no longer holds {} sources seen before ({list}) — more than {MAX_RETIRED} at once looks like a bad source answer: nothing is retired", gone.len()));
        return Vec::new();
    }
    if !gone.is_empty() {
        ctx.log(&format!("{}left the source campaign: {list} — its variants {}", if dry { "(dry) " } else { "" }, if dry { "would leave our playlists" } else { "leave our playlists" }));
    }
    if dry {
        Vec::new()
    } else {
        gone
    }
}

/// The playlist a variant's campaign should hold: our maps in the source order (`order`, already limited
/// to the uids the campaign holds), then whatever else it holds that is not ours, minus `retired`.
fn desired_playlist(order: &[String], cur: &[String], retired: &BTreeSet<String>) -> Vec<String> {
    let mut d: Vec<String> = order.iter().filter(|u| !retired.contains(*u)).cloned().collect();
    d.extend(cur.iter().filter(|u| !order.contains(u) && !retired.contains(*u)).cloned());
    d
}

/// The playlists in source order, verified, with the variants of retired sources taken out. A failure here
/// (a token, a Nadeo answer) does not abort the run before its state write: the variant's maps are marked
/// with the reason, and the next run re-checks (20261209-172540: a 502 here left three uploaded maps with
/// no record). Nothing but a retired source's variant ever leaves a playlist.
fn sync_playlists(ctx: &Ctx, srcs: &[Src], camps: &[String], playlists: &[Vec<String>], retired: &[(String, String, String)]) -> (Vec<Vec<String>>, Vec<Option<String>>) {
    let cfg = &ctx.cfg;
    let tok2 = ensure_tokens(ctx);
    let auth_live = tok2.as_ref().map(|t| format!("Authorization: {}", t.live)).unwrap_or_default();
    let mut finals: Vec<Vec<String>> = Vec::new();
    let mut playlist_err: Vec<Option<String>> = vec![None; cfg.variants.len()];
    for (vi, v) in cfg.variants.iter().enumerate() {
        if camps[vi].is_empty() {
            finals.push(Vec::new());
            continue;
        }
        let retired_v: BTreeSet<String> = retired.iter().filter_map(|(_, uid, _)| v.expected_uid(uid)).collect();
        let step = || -> Result<(Vec<String>, usize), String> {
            if let Err(e) = &tok2 {
                return Err(format!("tokens: {e}"));
            }
            let cur = crate::nadeo::campaign_playlist(&auth_live, &cfg.club, &camps[vi])?;
            let order: Vec<String> = srcs.iter().filter_map(|s| v.expected_uid(&s.uid)).filter(|u| cur.contains(u)).collect();
            let desired = desired_playlist(&order, &cur, &retired_v);
            let gone: Vec<&String> = cur.iter().filter(|u| retired_v.contains(*u)).collect();
            let kept: BTreeSet<&String> = cur.iter().filter(|u| !retired_v.contains(*u)).collect();
            let after: BTreeSet<&String> = desired.iter().collect();
            let mut dropped = 0;
            if desired != cur && after.is_superset(&kept) {
                crate::nadeo::campaign_set(&auth_live, &cfg.club, &camps[vi], &v.campaign, &desired)?;
                dropped = gone.len();
                if dropped > 0 {
                    ctx.log(&format!("campaign {}: {} map(s) of retired sources left the playlist ({}); {} maps in the source order", v.campaign, dropped, gone.iter().map(|u| u.as_str()).collect::<Vec<_>>().join(", "), desired.len()));
                } else {
                    ctx.log(&format!("campaign {}: playlist reordered to the source order ({} maps)", v.campaign, desired.len()));
                }
            }
            Ok((crate::nadeo::campaign_playlist(&auth_live, &cfg.club, &camps[vi])?, dropped))
        };
        match step() {
            Ok((fin, dropped)) => {
                if fin.len() + dropped < playlists[vi].len() {
                    ctx.log(&format!("WARNING: campaign {} has {} maps, fewer than the {} at the start of the run less the {dropped} retired", v.campaign, fin.len(), playlists[vi].len()));
                }
                finals.push(fin);
            }
            Err(e) => {
                ctx.log(&format!("campaign {}: playlist step FAILED: {}", v.campaign, one_line(&e)));
                playlist_err[vi] = Some(one_line(&e));
                finals.push(Vec::new());
            }
        }
    }
    (finals, playlist_err)
}

fn fail(j: &mut Job, why: String) {
    if j.fail.is_none() {
        j.fail = Some(why);
    }
}

fn fetch_sources(ctx: &Ctx, t: &Tokens, srcs: &mut [Src], jobs: &mut [Job]) {
    let need: BTreeSet<usize> = jobs.iter().filter(|j| j.fail.is_none()).map(|j| j.src).collect();
    let auth_core = format!("Authorization: {}", t.core);
    for si in need {
        let src = &mut srcs[si];
        let changed = jobs.iter().any(|j| j.src == si && j.why.starts_with("source updated"));
        let r = (|| -> Result<(), String> {
            if !src.file.exists() || changed {
                let tmp = src.file.with_extension("dl");
                let o = Command::new("curl").args(["-s", "-L", "--max-time", "600", "--retry", "2", "-H", &auth_core, "-o", &tmp.display().to_string(), "-w", "%{http_code}", &src.file_url]).output().map_err(|e| format!("curl: {e}"))?;
                let code = String::from_utf8_lossy(&o.stdout).to_string();
                if code.trim() != "200" {
                    return Err(format!("download HTTP {}", code.trim()));
                }
                std::fs::rename(&tmp, &src.file).map_err(|e| e.to_string())?;
            }
            let h = tmmaps::header::read(&src.file.display().to_string())?;
            if h.uid != src.uid {
                return Err(format!("the downloaded file's uid is {} (expected {})", h.uid, src.uid));
            }
            src.md5 = md5_file(&src.file);
            Ok(())
        })();
        match r {
            Ok(()) => ctx.log(&format!("source {} {}: {} ({} B, md5 {})", src.nn(), src.name, src.file.display(), std::fs::metadata(&src.file).map(|m| m.len()).unwrap_or(0), src.md5)),
            Err(e) => {
                ctx.log(&format!("source {} {}: FETCH FAILED: {e}", src.nn(), src.name));
                for j in jobs.iter_mut().filter(|j| j.src == si) {
                    fail(j, format!("fetch: {e}"));
                }
            }
        }
    }
}

fn pipeline_args(ctx: &Ctx, v: &Variant, nns: &[String], tracker: &Path, keep_zone: bool) -> Vec<String> {
    let mut a: Vec<String> = nns.to_vec();
    a.extend(sv(&["--src-dir", &ctx.p("src").display().to_string(), "--out-root", &ctx.p("build").display().to_string(), "--tag", &v.tag, "--out-prefix", &v.prefix, "--recipe", &ctx.p("recipe.env").display().to_string(), "--tracker", &tracker.display().to_string(), "--scale", &v.scale, "--times-scale", &v.times_scale, "--name-format", &v.name_format, "--alias-base", &v.alias_base.to_string(), "--env", &format!("TINY_BAKE_CACHE={}", ctx.p("bake-cache").display())]));
    if v.ceil_secs {
        a.push("--times-ceil-secs".into());
    }
    if keep_zone {
        a.push("--keep-zone-block".into());
    }
    a
}

fn build_all(ctx: &Ctx, srcs: &[Src], jobs: &mut [Job]) {
    let recipe = ctx.p("recipe.env");
    if !recipe.exists() {
        let _ = std::fs::write(&recipe, "");
    }
    for (vi, v) in ctx.cfg.variants.iter().enumerate() {
        let idx: Vec<usize> = (0..jobs.len()).filter(|&i| jobs[i].v == vi && jobs[i].fail.is_none()).collect();
        if idx.is_empty() {
            continue;
        }
        for &i in &idx {
            let nn = srcs[jobs[i].src].nn();
            jobs[i].shipped = ctx.p("build").join(format!("tiny{nn}")).join(&v.tag).join(v.file_name(&nn));
            jobs[i].lit = ctx.p("lit").join(&v.tag).join(v.file_name(&nn));
            // RESUME: a lit file of this very source (its md5 recorded beside it) is not built or baked again
            let side = std::fs::read_to_string(jobs[i].lit.with_extension("src-md5")).unwrap_or_default();
            if jobs[i].lit.exists() && side.trim() == srcs[jobs[i].src].md5 && side.trim() != "-" {
                jobs[i].reused = true;
                jobs[i].lightmap = std::fs::read_to_string(jobs[i].lit.with_extension("lightmap")).unwrap_or_else(|_| "editor".into()).trim().to_string();
                ctx.log(&format!("{} {}: lit file of this source already made ({}) — reused", nn, v.tag, jobs[i].lit.display()));
            }
        }
        let todo: Vec<usize> = idx.into_iter().filter(|&i| !jobs[i].reused).collect();
        if todo.is_empty() {
            continue;
        }
        let tracker = ctx.run.join(format!("pipeline-{}.tsv", v.tag));
        let nns: Vec<String> = todo.iter().map(|&i| srcs[jobs[i].src].nn()).collect();
        ctx.log(&format!("build {}: {}", v.tag, nns.join(" ")));
        if let Err(e) = crate::pipeline::cmd(&{
            let mut a = pipeline_args(ctx, v, &nns, &tracker, false);
            a.extend(sv(&["--max-bytes", &ctx.cfg.max_bytes.to_string(), "--no-shoot", "--no-publish"]));
            a
        }) {
            ctx.log(&format!("build {}: {}", v.tag, one_line(&e)));
        }
        // a Stadium file with no block at all: the shipped file AND its bake copy keep one zone block
        // (the editor's lightmapper needs a block; on Stadium a kept block adds objects to the table)
        let mut keep: Vec<String> = Vec::new();
        for &i in &todo {
            if jobs[i].shipped.exists() {
                let m = tmmaps::map::MapFile::load(&jobs[i].shipped);
                if m.blocks.is_empty() && m.baked.is_empty() {
                    keep.push(srcs[jobs[i].src].nn());
                    jobs[i].keep_zone = true;
                }
            }
        }
        if !keep.is_empty() {
            ctx.log(&format!("build {}: {} carry no block — rebuilt with --keep-zone-block", v.tag, keep.join(" ")));
            let _ = crate::pipeline::cmd(&{
                let mut a = pipeline_args(ctx, v, &keep, &tracker, true);
                a.extend(sv(&["--max-bytes", &ctx.cfg.max_bytes.to_string(), "--no-shoot", "--no-publish"]));
                a
            });
        }
        let rows = read_tsv(&tracker);
        for &i in &todo {
            let nn = srcs[jobs[i].src].nn();
            let row = rows.iter().filter(|r| r.get("nn") == Some(&nn)).last().cloned().unwrap_or_default();
            let note = row.get("note").cloned().unwrap_or_default();
            if !jobs[i].shipped.exists() || note.starts_with("FAILED") {
                fail(&mut jobs[i], format!("build: {}", if note.is_empty() { "no output file (see the build log)".into() } else { note.clone() }));
            } else if note.contains("DOES NOT FIT") || note.contains("ITEM-CHECK FAILED") || note.contains("TIMES CHANGED") || note.contains("LAPS CHANGED") {
                fail(&mut jobs[i], format!("build gate: {note}"));
            } else {
                ctx.log(&format!("{nn} {}: built {} ({} B)", v.tag, jobs[i].shipped.display(), std::fs::metadata(&jobs[i].shipped).map(|m| m.len()).unwrap_or(0)));
            }
        }
    }
}

fn bake_all(ctx: &Ctx, srcs: &[Src], jobs: &mut [Job]) -> Result<(), String> {
    let manifest = ctx.run.join("bake-manifest.tsv");
    let _ = std::fs::remove_file(&manifest);
    for (vi, v) in ctx.cfg.variants.iter().enumerate() {
        for keep in [false, true] {
            let todo: Vec<usize> = (0..jobs.len()).filter(|&i| jobs[i].v == vi && jobs[i].fail.is_none() && !jobs[i].reused && jobs[i].keep_zone == keep).collect();
            if todo.is_empty() {
                continue;
            }
            let nns: Vec<String> = todo.iter().map(|&i| srcs[jobs[i].src].nn()).collect();
            let mut a: Vec<String> = nns.clone();
            a.extend(sv(&["--tracker", &ctx.run.join(format!("pipeline-{}.tsv", v.tag)).display().to_string(), "--src-dir", &ctx.p("src").display().to_string(), "--out-root", &ctx.p("build").display().to_string(), "--tag", &v.tag, "--out-prefix", &v.prefix, "--recipe", &ctx.p("recipe.env").display().to_string(), "--scale", &v.scale, "--times-scale", &v.times_scale, "--name-format", &v.name_format, "--alias-base", &v.alias_base.to_string(), "--report", &ctx.run.join("bake-copies.tsv").display().to_string(), "--manifest-out", &manifest.display().to_string(), "--lit-dir", &ctx.p("lit").join(&v.tag).display().to_string(), "--env", &format!("TINY_BAKE_CACHE={}", ctx.p("bake-cache").display())]));
            if v.ceil_secs {
                a.push("--times-ceil-secs".into());
            }
            if keep {
                a.push("--keep-zone-block".into());
            }
            if let Err(e) = crate::bakecopy::cmd(&a) {
                ctx.log(&format!("bake copies {}: {}", v.tag, one_line(&e)));
            }
            for &i in &todo {
                let nn = srcs[jobs[i].src].nn();
                jobs[i].copy = ctx.p("build").join(format!("tiny{nn}")).join(format!("{}-bake", v.tag)).join(v.file_name(&nn));
                if !jobs[i].copy.exists() {
                    fail(&mut jobs[i], "bake copy: not built or its item list differs (see bake-copies.tsv)".into());
                    continue;
                }
                // shipped and copy must agree block for block (the lightmap's object table)
                let (sm, cm) = (tmmaps::map::MapFile::load(&jobs[i].shipped), tmmaps::map::MapFile::load(&jobs[i].copy));
                let names = |m: &tmmaps::map::MapFile| m.blocks.iter().map(|b| b.name.clone()).collect::<Vec<_>>();
                if names(&sm) != names(&cm) || sm.baked.len() != cm.baked.len() {
                    fail(&mut jobs[i], format!("bake copy: blocks differ from the shipped file ({} vs {} blocks)", cm.blocks.len(), sm.blocks.len()));
                }
            }
        }
    }
    let todo: Vec<usize> = (0..jobs.len()).filter(|&i| jobs[i].fail.is_none() && !jobs[i].reused).collect();
    if todo.is_empty() {
        return Ok(());
    }
    // keep only the manifest rows of good copies (a failed check above leaves its row out)
    let rows: Vec<String> = std::fs::read_to_string(&manifest).unwrap_or_default().lines().filter(|l| todo.iter().any(|&i| l.starts_with(&format!("{}\t", jobs[i].copy.display())))).map(String::from).collect();
    std::fs::write(&manifest, rows.join("\n") + "\n").map_err(|e| format!("{}: {e}", manifest.display()))?;
    for &i in &todo {
        let _ = std::fs::remove_file(&jobs[i].lit);
    }
    for (pass, reduced) in [("editor", false), ("editor-reduced", true)] {
        let left: Vec<usize> = todo.iter().copied().filter(|&i| jobs[i].fail.is_none() && !jobs[i].lit.exists()).collect();
        if left.is_empty() {
            break;
        }
        wait_for_box(ctx, &format!("the {pass} bakes"))?;
        let report = ctx.run.join(format!("lightmap-{pass}.tsv"));
        let mut a = sv(&["--manifest", &manifest.display().to_string(), "--quality", &ctx.cfg.quality, "--group", &ctx.cfg.group.to_string(), "--report", &report.display().to_string(), "--wsx", "local", "--box-tinyctl", &ctx.exe, "--box-tmdrive", &ctx.cfg.tmdrive, "--stage-plugin", &ctx.cfg.plugin, "--shootctl", &ctx.cfg.shootctl, "--tmdrive-wait", &ctx.cfg.box_wait_s.to_string(), "--purpose", &format!("Altered BIG Cup sync {}: {pass} lightmaps", ctx.stamp)]);
        if reduced {
            a.push("--reduced".into());
        }
        ctx.log(&format!("lightmaps ({pass}): {} map(s), groups of {}", left.len(), ctx.cfg.group));
        if let Err(e) = crate::bakerun::lightmap_run(&a) {
            ctx.log(&format!("lightmaps ({pass}): {}", one_line(&e)));
        }
        let rep = read_tsv(&report);
        for &i in &left {
            let row = rep.iter().filter(|r| r.get("copy").map(|c| Path::new(c) == jobs[i].copy).unwrap_or(false)).last().cloned().unwrap_or_default();
            let verdict = row.get("verdict").cloned().unwrap_or_else(|| "no report row".into());
            if verdict.contains("BOX BUSY") {
                return Err(format!("BUSY: {verdict}"));
            }
            if jobs[i].lit.exists() && verdict == "ok" {
                jobs[i].lightmap = pass.to_string();
                let _ = std::fs::write(jobs[i].lit.with_extension("lightmap"), pass);
                ctx.log(&format!("{} {}: lit ({pass}, {} s compute) → {}", srcs[jobs[i].src].nn(), ctx.cfg.variants[jobs[i].v].tag, row.get("compute_s").cloned().unwrap_or_default(), jobs[i].lit.display()));
            } else {
                let _ = std::fs::remove_file(&jobs[i].lit);
                jobs[i].lightmap = format!("{pass} FAILED: {verdict}");
                ctx.log(&format!("{} {}: {pass} bake FAILED: {verdict}", srcs[jobs[i].src].nn(), ctx.cfg.variants[jobs[i].v].tag));
            }
        }
    }
    for &i in &todo {
        if !jobs[i].lit.exists() {
            let why = jobs[i].lightmap.clone();
            fail(&mut jobs[i], format!("not lit: {why}"));
        }
        for ext in ["bakecopy.Map.Gbx", "reduced0.Map.Gbx", "restoring.Map.Gbx"] {
            let _ = std::fs::remove_file(jobs[i].lit.with_extension(ext));
        }
    }
    Ok(())
}

fn gate_all(ctx: &Ctx, srcs: &[Src], jobs: &mut [Job]) {
    let lmtool = Path::new(&ctx.exe).with_file_name("lmtool");
    let census = ctx.run.join("census.tsv");
    let mut ca = sv(&["--sources", &ctx.p("src").display().to_string(), "--out", &census.display().to_string()]);
    for v in &ctx.cfg.variants {
        if ctx.p("lit").join(&v.tag).is_dir() {
            ca.push("--built".into());
            ca.push(format!("{}:{}", if v.tag == "tiny" { "tiny".to_string() } else { format!("x{}", v.scale) }, ctx.p("lit").join(&v.tag).display()));
        }
    }
    let _ = crate::gencensus::cmd(&ca);
    let crows = read_tsv(&census);
    for j in jobs.iter_mut().filter(|j| j.fail.is_none()) {
        let nn = srcs[j.src].nn();
        let tag = ctx.cfg.variants[j.v].tag.clone();
        j.bytes = std::fs::metadata(&j.lit).map(|m| m.len()).unwrap_or(0);
        if j.bytes > CAP_BYTES {
            fail(j, format!("lit file {} B is over the {CAP_BYTES} B upload cap (lower max_bytes in club-sync.conf and rerun)", j.bytes));
            continue;
        }
        let mut ft = Command::new(&lmtool).arg("filetime-check").arg(&j.lit).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr)).unwrap_or_default();
        if !ft.contains("EQUAL") {
            let fixed = j.lit.with_extension("ftfix.Map.Gbx");
            let _ = Command::new(&lmtool).arg("filetime-fix").arg(&j.lit).arg("--out").arg(&fixed).output();
            if fixed.exists() {
                let _ = std::fs::rename(&fixed, &j.lit);
                ft = Command::new(&lmtool).arg("filetime-check").arg(&j.lit).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr)).unwrap_or_default();
            }
        }
        j.filetime = if ft.contains("EQUAL") { "EQUAL".into() } else { format!("NOT EQUAL: {}", one_line(ft.trim())) };
        if !ft.contains("EQUAL") {
            let why = j.filetime.clone();
            fail(j, format!("filetime word {why}"));
            continue;
        }
        let base = j.lit.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        j.census = crows.iter().find(|r| r.get("file").map(|f| f.ends_with(&format!("/{tag}/{base}"))).unwrap_or(false)).and_then(|r| r.get("verdict").cloned()).unwrap_or_else(|| "no census row".into());
        if j.census != "ok" {
            let why = j.census.clone();
            fail(j, format!("genealogy census {why}"));
            continue;
        }
        // THE LAPS GATE (2026-12-09, the first multilap map): lap race + lap count, in the header chunk,
        // the body chunk and the XML, equal to the source's; and the race's start and finish exist (a
        // multilap map: one StartFinish placement is both)
        match (tmmaps::header::laps(&srcs[j.src].file.display().to_string()), tmmaps::header::laps(&j.lit.display().to_string())) {
            (Ok(a), Ok(b)) if a.same_laps(&b) => j.laps = b.describe(),
            (Ok(a), Ok(b)) => {
                fail(j, format!("LAPS CHANGED: source {} vs ours {}", a.describe(), b.describe()));
                continue;
            }
            (Err(e), _) | (_, Err(e)) => {
                fail(j, format!("laps unreadable: {}", one_line(&e)));
                continue;
            }
        }
        {
            let m = tmmaps::map::MapFile::load(&j.lit);
            let has = |tags: &[&str]| m.items.iter().any(|it| it.waypoint_tag.as_deref().map(|t| tags.contains(&t)).unwrap_or(false)) || m.blocks.iter().any(|b| b.waypoint_tag.as_deref().map(|t| tags.contains(&t)).unwrap_or(false));
            if !has(&tmmaps::map::START_TAGS) || !has(&tmmaps::map::FINISH_TAGS) {
                fail(j, "no start (Spawn/StartFinish) or no finish (Goal/StartFinish) placement in the lit file".into());
                continue;
            }
        }
        j.md5 = md5_file(&j.lit);
        j.name = tmmaps::header::read(&j.lit.display().to_string()).map(|h| h.name).unwrap_or_default();
        let _ = std::fs::write(j.lit.with_extension("src-md5"), &srcs[j.src].md5);
        ctx.log(&format!("{nn} {tag}: gates ok — {} B ≤ cap, filetime EQUAL, census ok, laps as the source ({}), md5 {}", j.bytes, j.laps, j.md5));
    }
}

fn check_all(ctx: &Ctx, srcs: &[Src], jobs: &mut [Job]) -> Result<(), String> {
    let checks_path = ctx.p("state/checks.tsv");
    let mut checks = read_tsv(&checks_path);
    for (vi, v) in ctx.cfg.variants.iter().enumerate() {
        let idx: Vec<usize> = (0..jobs.len()).filter(|&i| jobs[i].v == vi && jobs[i].fail.is_none()).collect();
        // a start check of these very bytes from an earlier run stands (md5 equality)
        let mut todo = Vec::new();
        for &i in &idx {
            match checks.iter().find(|r| r.get("md5") == Some(&jobs[i].md5) && r.get("start").map(|s| s.starts_with("PASS")).unwrap_or(false)) {
                Some(r) => {
                    jobs[i].start = r.get("start").cloned().unwrap_or_default();
                    jobs[i].start_row = r.get("row").cloned().unwrap_or_default();
                    ctx.log(&format!("{} {}: start check of these bytes already PASSED (run {}) — reused", srcs[jobs[i].src].nn(), v.tag, r.get("run").cloned().unwrap_or_default()));
                }
                None => todo.push(i),
            }
        }
        if todo.is_empty() {
            continue;
        }
        wait_for_box(ctx, &format!("the {} start checks", v.tag))?;
        let manifest = ctx.run.join(format!("check-{}.manifest.tsv", v.tag));
        let rows: Vec<String> = todo.iter().map(|&i| format!("{0}\t{0}\t{0}\t{1}", jobs[i].lit.display(), jobs[i].name)).collect();
        std::fs::write(&manifest, rows.join("\n") + "\n").map_err(|e| format!("{}: {e}", manifest.display()))?;
        let report = ctx.run.join(format!("check-{}.tsv", v.tag));
        let frames_win = format!("{FRAMES_WIN_ROOT}/{}", ctx.stamp);
        let mut a = sv(&["--manifest", &manifest.display().to_string(), "--check-only", "--tolerance", &v.tolerance, "--group", &ctx.cfg.group.to_string(), "--report", &report.display().to_string(), "--wsx", "local", "--box-tinyctl", &ctx.exe, "--box-tmdrive", &ctx.cfg.tmdrive, "--stage-plugin", &ctx.cfg.plugin, "--shootctl", &ctx.cfg.shootctl, "--tmdrive-wait", &ctx.cfg.box_wait_s.to_string(), "--load-wait", &ctx.cfg.load_wait, "--frames", &frames_win, "--frame-at-ms", &ctx.cfg.frame_at_ms, "--frame-shots", &ctx.cfg.frame_shots, "--purpose", &format!("Altered BIG Cup sync {}: {} start checks (play-loads)", ctx.stamp, v.tag)]);
        if ctx.cfg.drive_ms.parse::<u64>().map(|v| v > 0).unwrap_or(false) {
            a.extend(sv(&["--drive-ms", &ctx.cfg.drive_ms, "--drive-shots", &ctx.cfg.drive_shots]));
        }
        ctx.log(&format!("start checks {}: {} map(s) (a real play-load each, frames to {frames_win})", v.tag, todo.len()));
        if let Err(e) = crate::bakerun::lightmap_run(&a) {
            ctx.log(&format!("start checks {}: {}", v.tag, one_line(&e)));
        }
        if ctx.cfg.drive_ms.parse::<u64>().map(|v| v > 0).unwrap_or(false) {
            // the drives' keypresses end with this phase: the idle gate discounts input up to now
            ctx.own_input.set(Some(Instant::now()));
        }
        let text = std::fs::read_to_string(&report).unwrap_or_default();
        for &i in &todo {
            let lit = jobs[i].lit.display().to_string();
            let line = text.lines().filter(|l| l.split('\t').nth(1) == Some(lit.as_str())).last().unwrap_or("").to_string();
            let c: Vec<&str> = line.split('\t').collect();
            let verdict = c.get(2).copied().unwrap_or("no report row").to_string();
            if verdict.contains("BOX BUSY") {
                return Err(format!("BUSY: {verdict}"));
            }
            jobs[i].start = c.get(6).copied().unwrap_or("-").to_string();
            jobs[i].start_row = line.clone();
            if verdict == "checked" && jobs[i].start.starts_with("PASS") {
                checks.push([("md5", jobs[i].md5.clone()), ("start", jobs[i].start.clone()), ("run", ctx.stamp.clone()), ("row", line.replace('\t', "\u{1f}"))].into_iter().map(|(k, v)| (k.to_string(), v)).collect());
                ctx.log(&format!("{} {}: start check {} (play-load in the game)", srcs[jobs[i].src].nn(), v.tag, jobs[i].start));
            } else {
                let why = format!("start check: {verdict} / {}", jobs[i].start);
                fail(&mut jobs[i], why);
            }
            let _ = std::fs::remove_file(jobs[i].lit.with_extension("checkcopy.Map.Gbx"));
        }
        // the frames as small JPEGs under frames/<stamp>/ (the PNGs on C: deleted: C: runs full)
        let out_dir = ctx.p("frames").join(&ctx.stamp);
        let _ = std::fs::create_dir_all(&out_dir);
        if let Ok(rd) = std::fs::read_dir(&frames_win) {
            for e in rd.flatten() {
                let p = e.path();
                let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if !name.ends_with(".png") {
                    continue;
                }
                let jpg = p.with_extension("jpg");
                let _ = Command::new(crate::play::BOX_FFMPEG).args(["-nostdin", "-y", "-loglevel", "error", "-i", &crate::wsx::to_win(&p.display().to_string()), "-vf", "scale=1280:-1", "-q:v", "4", &crate::wsx::to_win(&jpg.display().to_string())]).output();
                // lr<pid>-<group>-<file stem>-<k>.png → <file stem>-<k>.jpg
                let short = name.splitn(3, '-').nth(2).unwrap_or(&name).trim_end_matches(".png").to_string();
                if jpg.exists() && std::fs::copy(&jpg, out_dir.join(format!("{short}.jpg"))).is_ok() {
                    let _ = std::fs::remove_file(&p);
                    let _ = std::fs::remove_file(&jpg);
                }
            }
        }
    }
    write_tsv(&checks_path, &["md5", "start", "run", "row"], &checks)?;
    Ok(())
}

fn publish_all(ctx: &Ctx, srcs: &[Src], camps: &[String], jobs: &mut [Job]) -> Result<(), String> {
    let ready: Vec<usize> = (0..jobs.len()).filter(|&i| jobs[i].fail.is_none()).collect();
    if ready.is_empty() {
        return Ok(());
    }
    let _ = ensure_tokens(ctx)?;
    for (vi, v) in ctx.cfg.variants.iter().enumerate() {
        let idx: Vec<usize> = ready.iter().copied().filter(|&i| jobs[i].v == vi).collect();
        if idx.is_empty() {
            continue;
        }
        let manifest = ctx.run.join(format!("publish-{}.manifest.tsv", v.tag));
        let rows: Vec<String> = idx.iter().map(|&i| format!("{}\t{}", jobs[i].lit.display(), jobs[i].name)).collect();
        std::fs::write(&manifest, rows.join("\n") + "\n").map_err(|e| format!("{}: {e}", manifest.display()))?;
        // the gate's start-check file: this run's report rows + the stored rows of reused checks
        let gate = ctx.run.join(format!("gate-start-{}.tsv", v.tag));
        let mut g = String::from("copy\tout\tverdict\tcompute_s\twall_s\tout_bytes\tstart\n");
        for &i in &idx {
            g.push_str(&jobs[i].start_row.replace('\u{1f}', "\t"));
            g.push('\n');
        }
        std::fs::write(&gate, g).map_err(|e| format!("{}: {e}", gate.display()))?;
        let results = ctx.run.join(format!("publish-{}.tsv", v.tag));
        let a = sv(&["--manifest", &manifest.display().to_string(), "--results", &results.display().to_string(), "--club", &ctx.cfg.club, "--campaign", &camps[vi], "--campaign-name", &v.campaign, "--shootctl", &format!("tokens:{}", ctx.p("tokens").display()), "--gate-startcheck", &gate.display().to_string(), "--gate-census", &ctx.run.join("census.tsv").display().to_string(), "--outdir", &ctx.run.join("readback").display().to_string()]);
        ctx.log(&format!("publish {}: {} map(s) into {} ({})", v.tag, idx.len(), v.campaign, camps[vi]));
        if let Err(e) = crate::batch::publish_batch_cmd(&a) {
            ctx.log(&format!("publish {}: {}", v.tag, one_line(&e)));
        }
        let res = read_tsv(&results);
        for &i in &idx {
            let lit = jobs[i].lit.display().to_string();
            match res.iter().find(|r| r.get("path") == Some(&lit)) {
                Some(r) if r.get("verdict").map(|v| v.starts_with("FAILED")).unwrap_or(true) => {
                    jobs[i].publish = format!("upload {}", r.get("verdict").cloned().unwrap_or_else(|| "FAILED (no verdict)".into()));
                    let why = jobs[i].publish.clone();
                    fail(&mut jobs[i], why);
                }
                Some(r) => {
                    jobs[i].publish = format!("{} ({})", r.get("verdict").cloned().unwrap_or_default(), r.get("how").cloned().unwrap_or_default());
                    jobs[i].map_id = r.get("mapId").cloned().unwrap_or_default();
                    if r.get("uid") != Some(&jobs[i].uid) {
                        let why = format!("uploaded uid {} ≠ expected {}", r.get("uid").cloned().unwrap_or_default(), jobs[i].uid);
                        fail(&mut jobs[i], why);
                    }
                }
                None => {
                    jobs[i].publish = "not uploaded (publish gate refused or the batch failed; see the log)".into();
                    let why = jobs[i].publish.clone();
                    fail(&mut jobs[i], why);
                }
            }
            ctx.log(&format!("{} {}: upload {}", srcs[jobs[i].src].nn(), v.tag, jobs[i].publish));
        }
    }
    Ok(())
}

fn summarize(ctx: &Ctx, srcs: &[Src], camps: &[String], playlists: &[Vec<String>], jobs: &[Job], state: &[Row], retired: &[(String, String, String)]) -> String {
    let cfg = &ctx.cfg;
    let mut out = format!("ALTERED BIG CUP SYNC — run {} finished {}\n", ctx.stamp, utc(now_s()));
    for (vi, v) in cfg.variants.iter().enumerate() {
        out.push_str(&format!("  campaign {:<18} {:>8}  {} maps live\n", v.campaign, camps.get(vi).cloned().unwrap_or_default(), playlists.get(vi).map(|p| p.len()).unwrap_or(0)));
    }
    out.push_str("src  name                         var   uid                          status        bytes      lightmap        start          md5 / reason\n");
    let mut live = 0usize;
    let mut total = 0usize;
    for s in srcs {
        for (vi, v) in cfg.variants.iter().enumerate() {
            let Some(uid) = v.expected_uid(&s.uid) else { continue };
            total += 1;
            let is_live = playlists.get(vi).map(|p| p.contains(&uid)).unwrap_or(false);
            let job = jobs.iter().find(|j| j.uid == uid);
            let st = state.iter().find(|r| r.get("uid") == Some(&uid));
            let get = |k: &str| st.and_then(|r| r.get(k)).cloned().unwrap_or_else(|| "-".into());
            let (status, detail) = match job {
                Some(j) if j.fail.is_some() => ("NOT SHIPPED".to_string(), j.fail.clone().unwrap_or_default()),
                Some(j) => (format!("SHIPPED{}", if j.why == "new" { "" } else { " (update)" }), j.publish.clone()),
                None if is_live => ("live".to_string(), get("publish")),
                None => ("skipped".to_string(), "not in this run's scope (--only/--variants)".to_string()),
            };
            if is_live && job.map(|j| j.fail.is_none()).unwrap_or(true) {
                live += 1;
            }
            let bytes = job.map(|j| j.bytes.to_string()).filter(|b| b != "0").unwrap_or_else(|| get("bytes"));
            let lm = job.map(|j| j.lightmap.clone()).filter(|x| !x.is_empty()).unwrap_or_else(|| get("lightmap"));
            let start = job.map(|j| j.start.clone()).filter(|x| !x.is_empty()).unwrap_or_else(|| get("start"));
            out.push_str(&format!("{:<4} {:<28} {:<5} {:<28} {:<13} {:<10} {:<15} {:<14} {}\n", s.nn(), s.name.chars().take(28).collect::<String>(), v.tag, uid, status, bytes, lm.chars().take(15).collect::<String>(), start.chars().take(14).collect::<String>(), detail));
        }
    }
    for (idx, uid, name) in retired {
        out.push_str(&format!("{:<4} {:<28} retired: left the source campaign ({uid}); its variants are out of our playlists\n", idx, name.chars().take(28).collect::<String>()));
    }
    let shipped = jobs.iter().filter(|j| j.fail.is_none()).count();
    let failed = jobs.iter().filter(|j| j.fail.is_some()).count();
    out.push_str(&format!("RESULT: {live}/{total} variant maps live; {shipped} shipped this run; {failed} not shipped{}\n", if failed > 0 { " — exit 1" } else { "" }));
    out
}

#[cfg(test)]
mod tests {
    use super::desired_playlist;
    use std::collections::BTreeSet;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_retired_source_leaves_the_playlist_and_the_rest_follows_the_source_order() {
        // 2026-12-15: GranaDy re-uploaded map 6 under a new uid; the run appended our new6 at the end
        let cur = s(&["a", "b", "old6", "c", "manual", "new6"]);
        let order = s(&["a", "b", "new6", "c"]);
        let retired: BTreeSet<String> = s(&["old6"]).into_iter().collect();
        assert_eq!(desired_playlist(&order, &cur, &retired), s(&["a", "b", "new6", "c", "manual"]));
    }

    #[test]
    fn with_nothing_retired_nothing_leaves_and_extras_keep_their_order() {
        let cur = s(&["a", "old6", "c", "manual", "new6", "b"]);
        let order = s(&["a", "b", "new6", "c"]);
        assert_eq!(desired_playlist(&order, &cur, &BTreeSet::new()), s(&["a", "b", "new6", "c", "old6", "manual"]));
    }
}

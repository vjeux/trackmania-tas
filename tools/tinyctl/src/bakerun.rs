//! `tinyctl bake-run` (ON THE BOX, under `tmdrive run`) and `tinyctl lightmap-run`
//! (the devserver half) — the editor's lightmap for SEVERAL maps in ONE game.
//!
//! Why: `shootctl lightmap --stage-plugin` launches and closes a game per map
//! (the quarantine policy of 2026-09-27: no agent plugin lives in Openplanet's
//! Plugins folder; a run stages its own and takes it out before the box is
//! released), and every launch after a by-PID kill goes through a COLD Ubisoft
//! launcher chain — ~150 s before the compute even starts, against a 50-s q4
//! compute (Fall 2026, 2026-10-01: 4 min per map, 50 maps). The coordinator's
//! word: one hold = stage once → launch once → bake up to N maps in that game
//! (the client leaks across loads; 4 is the Summer batches' safe count) → close
//! by PID → unstage; a crash or a refused load → relaunch. Per-map rules stay:
//! the game's *.LightMap.zip cache dropped before each bake, a fresh uid on the
//! copy (the devserver side does that), the fail-closed process probe before
//! each launch.
//!
//! ```text
//! box:  tinyctl bake-run --maps A.Map.Gbx,B.Map.Gbx,… --quality 4 --report R.tsv [--done D]
//!                        [--max-maps 4] [--stage-plugin DIR] [--shootctl PATH]
//!                        [--car-route carlog|wheels|/route]
//!       (maps = WSL paths of the staged copies; the saved files land in
//!        Maps/_lightmap/<stem>.Map.Gbx; the report row: map, saved, verdict, secs;
//!        the start check reads the car from /carlog by default — the /wheels
//!        route crashed the game during play in Nov 2026)
//! dev:  tinyctl lightmap-run --manifest M.tsv --quality 4 [--group 4] [--stage-plugin DIR]
//!                            [--report R.tsv] [--box-tinyctl PATH] [--car-route R]
//!       (the lightmap-batch manifest: copy, shipped, out, name; per group of
//!        `--group` rows: bake copies with a fresh uid and no password pushed
//!        to the box, one `tmdrive run -- bake-run` for the group, the saved
//!        files pulled, each transplanted into its shipped file → out)
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::nadeo::{game_pids, plugin_pong, StagedPlugin, QUARANTINE_PLUGIN, BOX_TOOLS, GAME_EXE};
use crate::wsx::Wsx;

const MAPS: &str = "/mnt/c/Users/vjeux/OneDrive/Documents/Trackmania/Maps";
const MAPS_SHOOT: &str = "/mnt/c/Users/vjeux/OneDrive/Documents/Trackmania/Maps/_shoot";
const GS_STORE: &str = "/mnt/c/Users/vjeux/OpenplanetNext/PluginStorage/GhostShooter";
const LM_CACHE: &str = "/mnt/c/ProgramData/Trackmania/Cache";
const STAGE: &str = "/home/vjeux/shoot/_stage";
const SHOTS: &str = "/mnt/c/Users/vjeux/tinyshots/_check";

fn get(shootctl: &str, route: &str, timeout_s: u64) -> String {
    let o = Command::new("timeout").arg(format!("{}", timeout_s + 5)).arg(shootctl).arg("get").arg(route).output();
    match o {
        Ok(o) => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        Err(_) => String::new(),
    }
}

fn ctx(shootctl: &str) -> Option<i64> {
    let body = get(shootctl, "/ctx", 5);
    let i = body.find("\"ctx\":")? + 6;
    let rest = &body[i..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn kill_pid(pid: u32) {
    let _ = Command::new("/mnt/c/Windows/System32/taskkill.exe").args(["/PID", &pid.to_string(), "/F"]).output();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(40) {
        if !game_pids().map(|p| p.contains(&pid)).unwrap_or(true) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
}

/// A Windows pid's working set in KB (`tasklist /FO CSV`), None when it cannot be read.
fn pid_mem_kb(pid: u32) -> Option<u64> {
    let o = Command::new("/mnt/c/Windows/System32/tasklist.exe").args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout);
    let line = s.lines().find(|l| l.contains(&format!("\"{pid}\"")))?;
    let mem = line.rsplit("\",\"").next()?.trim_matches(|c: char| !c.is_ascii_digit());
    mem.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
}

/// Our own game: launched by explorer (the plain Steam path), the plugin's
/// /ping awaited; closed by PID on drop.
struct MyGame {
    pid: u32,
    shootctl: String,
}

impl MyGame {
    fn launch(shootctl: &str, timeout: Duration) -> Result<MyGame, String> {
        let before = game_pids()?;
        if !before.is_empty() {
            return Err(format!("a Trackmania is running (pid {before:?}) that this run did not launch — not ours; nothing touched"));
        }
        Command::new("/mnt/c/Windows/explorer.exe").arg(GAME_EXE).output().map_err(|e| format!("explorer.exe: {e}"))?;
        let t0 = Instant::now();
        // OUR pid = the first Trackmania that appears after our launch; a silent plugin closes
        // THAT pid only — never a sweep of every game pid (a human's game started during the
        // wait is not ours to close; the no-kill rule of 2026-10-02)
        let mut our_pid: Option<u32> = None;
        let mut pid_seen: Option<Instant> = None;
        loop {
            if our_pid.is_none() {
                our_pid = game_pids().unwrap_or_default().into_iter().find(|p| !before.contains(p));
                if our_pid.is_some() {
                    pid_seen = Some(Instant::now());
                }
            }
            if plugin_pong(shootctl) {
                break;
            }
            // THE LAUNCHER STUB: right after a client crash the next launch can hang as a
            // ~77 MB Trackmania.exe that never loads (Steam still counts the dead game as
            // running) — 400 s lost per map in Nov 2026; a pid still under 200 MB after 90 s is
            // that stub: ours, closed, and the caller's next attempt comes up in ~20 s. The 90 s run
            // from the moment the pid APPEARED: since 2026-12-05 every launch first sits ~2 min in
            // Steam's RunningInstallScript (the Ubisoft Connect Services step) with no game process,
            // and a real game seen a second after that wait is still small
            if let (Some(p), true) = (our_pid, pid_seen.map(|s| s.elapsed() > Duration::from_secs(90)).unwrap_or(false)) {
                if pid_mem_kb(p).map(|kb| kb < 200_000).unwrap_or(false) {
                    kill_pid(p);
                    return Err(format!("our game pid {p} hung as the launcher stub (under 200 MB after 90 s) — closed"));
                }
            }
            if t0.elapsed() > timeout {
                if let Some(p) = our_pid {
                    kill_pid(p);
                }
                return Err(format!("the plugin never answered /ping within {} s after the launch ({})", timeout.as_secs(), if our_pid.is_some() { "our game closed again" } else { "no game process appeared; nothing touched" }));
            }
            std::thread::sleep(Duration::from_millis(1500));
        }
        let pids = game_pids()?;
        if pids.len() != 1 {
            return Err(format!("{} Trackmania pids after the launch ({pids:?}) — not touching any", pids.len()));
        }
        Ok(MyGame { pid: pids[0], shootctl: shootctl.to_string() })
    }
    fn alive(&self) -> bool {
        game_pids().map(|p| p.contains(&self.pid)).unwrap_or(false)
    }
    /// /back until the menu (ctx 0); the save prompt on the way out answered.
    fn to_menu(&self) -> Result<(), String> {
        for _ in 0..12 {
            if ctx(&self.shootctl) == Some(0) {
                return Ok(());
            }
            if !self.alive() {
                return Err("the game is gone on the way to the menu".into());
            }
            let _ = get(&self.shootctl, "/back", 20);
            let _ = get(&self.shootctl, "/dismiss", 10);
            std::thread::sleep(Duration::from_millis(1500));
        }
        Err(format!("the game never reached the menu (ctx {:?})", ctx(&self.shootctl)))
    }
    fn ready(&self) -> Result<(), String> {
        let body = get(&self.shootctl, "/await?c=ready&ms=60000", 75);
        if body.contains("\"ok\":true") {
            Ok(())
        } else {
            Err(format!("the title never got ready: {}", body.chars().take(120).collect::<String>()))
        }
    }
}

impl Drop for MyGame {
    fn drop(&mut self) {
        kill_pid(self.pid);
        eprintln!("  game pid {} closed", self.pid);
    }
}

/// One map in the open game: load in the editor, compute, save, (the start check:
/// the test drive and the car's position), back to the menu.
/// Returns (saved WSL path, compute seconds, "x y z" of the car or "-").
fn bake_one(g: &MyGame, map_wsl: &str, quality: u32, load_timeout: Duration, compute_timeout: Duration, startcheck: bool, check_only: bool, load_wait: Duration, shots: usize, shot_every_ms: u64) -> Result<(String, f64, String), String> {
    let shootctl = &g.shootctl;
    let name = Path::new(map_wsl).file_name().and_then(|n| n.to_str()).ok_or("map path has no file name")?.to_string();
    let stem = name.strip_suffix(".Map.Gbx").unwrap_or(&name).to_string();
    // the game's own lightmap cache (content-keyed) would serve a cached one instead of computing
    let mut dropped = 0;
    if let Ok(rd) = std::fs::read_dir(LM_CACHE) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().ends_with("LightMap.zip") && std::fs::remove_file(e.path()).is_ok() {
                dropped += 1;
            }
        }
    }
    // the map where the game loads from
    std::fs::create_dir_all(MAPS_SHOOT).map_err(|e| format!("{MAPS_SHOOT}: {e}"))?;
    let game_copy = format!("{MAPS_SHOOT}/{name}");
    std::fs::copy(map_wsl, &game_copy).map_err(|e| format!("{map_wsl} -> {game_copy}: {e}"))?;
    let game_map = format!("C:/Users/vjeux/OneDrive/Documents/Trackmania/Maps/_shoot/{name}");
    std::fs::write(format!("{GS_STORE}/editmap.txt"), &game_map).map_err(|e| format!("editmap.txt: {e}"))?;
    let t0 = Instant::now();
    if check_only {
        // the direct playground (`/playmap`, PlayMap on the file) — no editor session at all; the
        // editor's Test button did not open a test playground after a save (16, 2026-10-01)
        println!("  {name}: /playmap: {}", get(shootctl, "/playmap?mode=", 30));
        // a PlayMap that has not produced a playground in 100 s is the black-screen load stall
        // (loadloop's class): the caller relaunches and retries once
        let mut car = wait_for_car(g, &name, load_wait)?;
        // --shots N [--shot-every-ms MS]: screenshots of the playground (the intro camera flight, then
        // the car) through the box's own shotdpi.ps1 — a LOOK at a lit map without `tinyctl play`
        // (whose shootctl path cannot stage the quarantined plugin)
        if shots > 0 && !car.starts_with("NO VEHICLE") {
            let dir = format!("{SHOTS}/{stem}");
            let _ = std::fs::create_dir_all(&dir);
            for k in 0..shots {
                let file = format!("{dir}/shot-{k}.png");
                let win = format!("C:/Users/vjeux/tinyshots/_check/{stem}/shot-{k}.png").replace('/', "\\");
                let o = Command::new("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe").args(["-ExecutionPolicy", "Bypass", "-File", "C:\\Users\\vjeux\\shotdpi.ps1", &win]).output();
                let ok = o.map(|o| o.status.success()).unwrap_or(false) && std::fs::metadata(&file).map(|m| m.len() > 0).unwrap_or(false);
                println!("  {name}: shot {k} {} ({})", if ok { "taken" } else { "FAILED" }, file);
                std::thread::sleep(Duration::from_millis(shot_every_ms));
            }
        }
        // BAKE_RUN_REVERSE_MS=N: after the countdown, REVERSE (the Down arrow held N ms) and
        // report where the car comes to rest — the car's rear bumper against whatever stands
        // behind it (Hugo's Podium Reverse: the podium's front face; the resting position minus
        // the face plane = the car's origin-to-rear-bumper distance, 2026-10-05). The row's car
        // column then reads "spawn [x y z] reversed [x y z]".
        if let Some(ms) = std::env::var("BAKE_RUN_REVERSE_MS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|v| *v > 0) {
            std::thread::sleep(Duration::from_millis(5000)); // the 3-2-1 countdown
            let spawn = get(shootctl, car_route(), 15);
            let o = Command::new(shootctl).arg("key").arg("DOWN").arg("--hold-ms").arg(ms.to_string()).output();
            println!("  {name}: reverse {ms} ms: {}", o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_else(|e| e.to_string()));
            // settle: the position stops moving
            let mut last = String::new();
            let mut rest = String::new();
            for _ in 0..12 {
                std::thread::sleep(Duration::from_millis(500));
                let c = get(shootctl, car_route(), 15);
                let p = car_xyz(&c);
                if p == last && !p.is_empty() {
                    rest = p.clone();
                    break;
                }
                last = p;
                rest = last.clone();
            }
            car = format!("spawn [{}] reversed [{rest}]", car_xyz(&spawn));
            println!("  {name}: {car}");
        }
        // BAKE_RUN_FRAMES=DIR (box-side, under /mnt/c): one 4K screenshot of the playground per
        // map, DIR/<stem>-<k>.png at FRAME_AT_MS (default 6000) — the lightmap A/B of Hugo's STT
        // Center maps (2026-10-02): the same spot of the source and the edited map, the edited
        // map's stored lightmap either kept by the game (identical shading) or recomputed coarse
        if let Ok(dir) = std::env::var("BAKE_RUN_FRAMES") {
            let at_ms: u64 = std::env::var("BAKE_RUN_FRAME_AT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(6000);
            let n: usize = std::env::var("BAKE_RUN_FRAME_SHOTS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
            let _ = std::fs::create_dir_all(&dir);
            std::thread::sleep(Duration::from_millis(at_ms));
            for k in 0..n {
                let file = format!("{dir}/{stem}-{k}.png");
                let win = file.strip_prefix("/mnt/c/").map(|r| format!("C:\\{}", r.replace('/', "\\"))).unwrap_or(file.clone());
                let st = std::process::Command::new("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe")
                    .args(["-ExecutionPolicy", "Bypass", "-File", "C:\\Users\\vjeux\\shotdpi.ps1", &win])
                    .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).output();
                match st {
                    Ok(o) if o.status.success() => println!("  {name}: frame {file}"),
                    Ok(o) => println!("  {name}: frame {file} FAILED: {}", String::from_utf8_lossy(&o.stderr).trim()),
                    Err(e) => println!("  {name}: frame {file} FAILED: {e}"),
                }
                // between shots only: a drive (BAKE_RUN_DRIVE_MS) follows the last at once — at the race's GO
                // when FRAME_AT_MS is about 1 s (an uphill start, BTC 2026 - 07: the car rolls back off the
                // start in the seconds after GO when nothing holds the throttle, the source map too)
                if k + 1 < n {
                    std::thread::sleep(Duration::from_millis(3000));
                }
            }
        }
        // BAKE_RUN_DRIVE_MS=N (with BAKE_RUN_FRAMES=DIR, 2026-12-09, the first multilap map): after the static
        // frames, the accelerator held N ms (`shootctl key UP --hold-ms N`) while BAKE_RUN_DRIVE_SHOTS (default
        // 4) frames are taken, DIR/<stem>-drive-<k>.png — the car leaving the start (a multilap map: over its
        // start/finish line) with the race HUD (timer, checkpoints, laps) in the picture. The start check's
        // car position is the one read BEFORE the drive; the drive's distance is logged.
        if let (Ok(dir), Some(ms)) = (std::env::var("BAKE_RUN_FRAMES"), std::env::var("BAKE_RUN_DRIVE_MS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|v| *v > 0)) {
            let n: u64 = std::env::var("BAKE_RUN_DRIVE_SHOTS").ok().and_then(|v| v.parse().ok()).unwrap_or(4).max(1);
            let _ = std::fs::create_dir_all(&dir);
            let p0 = car_xyz(&get(shootctl, car_route(), 15));
            let key = Command::new(shootctl).arg("key").arg("UP").arg("--hold-ms").arg(ms.to_string()).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn();
            let t0 = Instant::now();
            for k in 0..n {
                // spread over the hold, the first a little after the key goes down
                let at = Duration::from_millis(ms * (k + 1) / (n + 1));
                if let Some(rest) = at.checked_sub(t0.elapsed()) {
                    std::thread::sleep(rest);
                }
                let file = format!("{dir}/{stem}-drive-{k}.png");
                let win = file.strip_prefix("/mnt/c/").map(|r| format!("C:\\{}", r.replace('/', "\\"))).unwrap_or(file.clone());
                let ok = Command::new("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe").args(["-ExecutionPolicy", "Bypass", "-File", "C:\\Users\\vjeux\\shotdpi.ps1", &win]).stdin(std::process::Stdio::null()).output().map(|o| o.status.success()).unwrap_or(false);
                println!("  {name}: drive frame {k} at {:.1} s {} ({file})", t0.elapsed().as_secs_f64(), if ok { "taken" } else { "FAILED" });
            }
            let held = match key {
                Ok(c) => c.wait_with_output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string() + String::from_utf8_lossy(&o.stderr).trim()).unwrap_or_else(|e| e.to_string()),
                Err(e) => format!("shootctl key: {e}"),
            };
            std::thread::sleep(Duration::from_millis(500));
            let p1 = car_xyz(&get(shootctl, car_route(), 15));
            let d = |a: &str, b: &str| -> Option<f32> {
                let (va, vb): (Vec<f32>, Vec<f32>) = (a.split_whitespace().filter_map(|x| x.parse().ok()).collect(), b.split_whitespace().filter_map(|x| x.parse().ok()).collect());
                (va.len() == 3 && vb.len() == 3).then(|| ((va[0] - vb[0]).powi(2) + (va[1] - vb[1]).powi(2) + (va[2] - vb[2]).powi(2)).sqrt())
            };
            println!("  {name}: drive {ms} ms ({held}): car [{p0}] -> [{p1}], {} m", d(&p0, &p1).map(|v| format!("{v:.1}")).unwrap_or_else(|| "?".into()));
        }
        let _ = std::fs::remove_file(&game_copy);
        // the car is read: no trip back to the menu (the client dies on the way out of a map —
        // the harness's crash, Nov 2026, the original maps too — and the next launch then hangs
        // as the launcher stub); the caller closes this game by PID and launches a fresh one
        return Ok(("-".into(), 0.0, car));
    }
    println!("  {name}: cache {dropped} dropped; /editmap: {}", get(shootctl, "/editmap", 30));
    loop {
        if t0.elapsed() > load_timeout {
            return Err(format!("the map did not open in {} s; last ctx {}", load_timeout.as_secs(), get(shootctl, "/ctx", 10)));
        }
        if !g.alive() {
            return Err("the game process is gone — the map crashed the client while loading".into());
        }
        let c = get(shootctl, "/ctx", 10);
        if c.contains("\"ctx\":1") {
            break;
        }
        let secs = t0.elapsed().as_secs();
        if secs >= 20 && secs % 20 == 0 {
            let dlg = get(shootctl, "/dlgtext", 10);
            let low = dlg.to_ascii_lowercase();
            if low.contains("load map") || low.contains("couldn") {
                return Err(format!("the editor refused the map: {}", dlg.trim()));
            }
            // the menu with a FrameMessage modal and no editor 30 s in = refused with some other
            // text (tiny 22, 2026-10-01: 900 s of waiting on a message box) — fail with the text
            // (a bare progress frame — "showbar" without text — is a slow load: wait it out)
            if secs >= 40 && c.contains("\"ctx\":0") && c.contains("FrameMessage") && low.contains("updating data") {
                let _ = get(shootctl, "/dismiss", 10);
                return Err(format!("the editor refused the map (FrameMessage after {secs} s): {}", dlg.trim().chars().take(200).collect::<String>()));
            }
        }
        if c.contains("FrameAskYesNo") {
            let _ = get(shootctl, "/yes", 10);
        }
        std::thread::sleep(Duration::from_millis(1500));
    }
    println!("  {name}: editor open after {:.1} s", t0.elapsed().as_secs_f64());
    std::thread::sleep(Duration::from_millis(4000));
    if check_only {
        // `--check-only`: no compute, no save — the start check alone on the pushed file
        let car = start_check(g, &name)?;
        let _ = std::fs::remove_file(&game_copy);
        // the car is read: a client that dies on its way back to the menu (the harness's crash
        // on leaving a map, Nov 2026 — the original maps too) does not undo the check; the
        // caller sees the dead game and launches a fresh one for the next map
        if let Err(e) = g.to_menu() {
            eprintln!("  {name}: after the check: {e} (the check stands)");
        }
        return Ok(("-".into(), 0.0, car));
    }
    let ts = Instant::now();
    println!("  {name}: /shadows q={quality}: {}", get(shootctl, &format!("/shadows?q={quality}"), 10));
    let mut saw_busy = false;
    loop {
        std::thread::sleep(Duration::from_millis(1000));
        if !g.alive() {
            return Err(format!("the game process is gone — the lightmapper crashed the client after {:.0} s", ts.elapsed().as_secs_f64()));
        }
        if ts.elapsed() > compute_timeout {
            return Err(format!("the lightmapper did not finish in {} s", compute_timeout.as_secs()));
        }
        let c = get(shootctl, "/ctx", 10);
        if c.contains("FrameAskYesNo") {
            let _ = get(shootctl, "/yes", 10);
        }
        let s = get(shootctl, "/shadowsq", 10);
        if s.contains("\"ready\":false") {
            saw_busy = true;
        } else if s.contains("\"ready\":true") && saw_busy {
            break;
        } else if !saw_busy && s.contains("\"ready\"") && ts.elapsed().as_secs() > 20 {
            return Err(format!("the lightmapper never ran (never saw the editor busy: {s})"));
        }
    }
    let compute_s = ts.elapsed().as_secs_f64();
    println!("  {name}: shadows done in {compute_s:.0} s");
    // the save, relative to the Maps folder
    let rel = format!("_lightmap/{stem}.Map.Gbx");
    let target = format!("{MAPS}/{rel}");
    let _ = std::fs::remove_file(&target);
    let _ = std::fs::create_dir_all(format!("{MAPS}/_lightmap"));
    std::fs::write(format!("{GS_STORE}/arg.txt"), &rel).map_err(|e| format!("arg.txt: {e}"))?;
    println!("  {name}: /mapsave {rel}: {}", get(shootctl, "/mapsave", 25));
    let tsave = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(1000));
        let c = get(shootctl, "/ctx", 10);
        if c.contains("FrameAskYesNo") {
            let _ = get(shootctl, "/yes", 10);
        }
        if let Ok(md) = std::fs::metadata(&target) {
            if md.len() > 0 {
                std::thread::sleep(Duration::from_millis(2000));
                if std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0) == md.len() {
                    break;
                }
            }
        }
        if !g.alive() {
            return Err("the game process is gone during SaveMap".into());
        }
        if tsave.elapsed() > Duration::from_secs(120) {
            return Err(format!("no file at {target} 120 s after SaveMap; ctx {}", c.trim()));
        }
    }
    let _ = std::fs::remove_file(&game_copy);
    println!("  {name}: saved {} ({} bytes)", target, std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0));
    // the START CHECK in the same session (`--startcheck`): the editor's test drive
    // (/edtest → the playground, ctx 3) and the car's resting position from /wheels —
    // the client-side half of `tinyctl startcheck`, without another push or load
    let car = if startcheck { start_check(g, &name)? } else { "-".to_string() };
    g.to_menu()?;
    Ok((target, compute_s, car))
}


/// The editor's test drive (/edtest → the playground, ctx 3) and the car's resting
/// position from /wheels, ~3.5 s in — the client-side half of `tinyctl startcheck`.
fn start_check(g: &MyGame, name: &str) -> Result<String, String> {
    let shootctl = &g.shootctl;
    let mut car = String::from("-");
    // whatever modal the save left (a lingering prompt swallows the test request): dismiss, then test
    let dlg = get(shootctl, "/dlgtext", 10);
    if !dlg.trim().is_empty() && !dlg.contains("no dialog") {
        println!("  {name}: dialog before the test drive: {} — dismissing", dlg.trim().chars().take(120).collect::<String>());
        let _ = get(shootctl, "/dismiss", 10);
        let _ = get(shootctl, "/yes", 10);
        std::thread::sleep(Duration::from_millis(1500));
    }
    println!("  {name}: /edtest: {} (ctx before {:?})", get(shootctl, "/edtest", 30), ctx(shootctl));
    car = wait_for_car(g, name, Duration::from_secs(240))?;
    Ok(car)
}

/// The playground's car: ctx 3 held for a second and a /wheels row; the position read
/// again 2.5 s later (the car has settled on the start). Logs /appstate every 20 s and
/// re-clicks the editor's Test button while no playground appears (an editor session).
/// The x y z of a `/wheels?ms=100` answer's first data row (wall_ms, t_ms, x, y, z, …), as "x y z".
/// The plugin route the check reads the car from (`--car-route`, set once by `bake-run`).
/// Default `/carlog?ms=100`: the GhostShooter /wheel and /wheels routes crashed the game
/// during play in Nov 2026, and a /carlog row leads with the same wall_ms, t_ms, x, y, z
/// columns, so `car_xyz` and the start check read it unchanged. `--car-route wheels` keeps
/// the old route; any `/route?query` is taken as written.
static CAR_ROUTE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn car_route() -> &'static str {
    CAR_ROUTE.get().map(String::as_str).unwrap_or("/carlog?ms=100")
}

fn car_route_arg(v: Option<&str>) -> Result<String, String> {
    match v {
        None | Some("carlog") => Ok("/carlog?ms=100".to_string()),
        Some("wheels") => Ok("/wheels?ms=100".to_string()),
        Some(r) if r.starts_with('/') => Ok(r.to_string()),
        Some(other) => Err(format!("--car-route {other}: carlog, wheels or a /route")),
    }
}

fn car_xyz(text: &str) -> String {
    for line in text.lines() {
        if line.starts_with('#') || line.starts_with("wall_ms") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() > 4 {
            return format!("{} {} {}", cols[2].trim(), cols[3].trim(), cols[4].trim());
        }
    }
    String::new()
}

fn wait_for_car(g: &MyGame, name: &str, timeout: Duration) -> Result<String, String> {
    let shootctl = &g.shootctl;
    let mut car = String::from("-");
    let p0 = Instant::now();
    let mut last_note = 0u64;
    loop {
        if p0.elapsed() > timeout {
            car = format!("NO VEHICLE (the playground never came up; last ctx {})", get(shootctl, "/ctx", 10).chars().take(100).collect::<String>());
            break;
        }
        let secs = p0.elapsed().as_secs();
        if secs >= 20 && secs / 20 != last_note {
            last_note = secs / 20;
            let app = get(shootctl, "/appstate", 10);
            println!("  {name}: test drive {secs} s: ctx {} app {} dlg {}", get(shootctl, "/ctx", 10).chars().take(100).collect::<String>(), app.chars().take(160).collect::<String>(), get(shootctl, "/dlgtext", 10).trim().chars().take(80).collect::<String>());
            // the Test button right after a SaveMap did nothing once (16, 2026-10-01: editor 1,
            // playground null for 150 s) — the editor was still busy with the save: click again
            if app.contains("\"playground\":null") && app.contains("\"editor\":1") && last_note <= 4 {
                let _ = get(shootctl, "/dismiss", 10);
                println!("  {name}: /edtest again: {}", get(shootctl, "/edtest", 30));
            }
        }
        if !g.alive() {
            return Err("the game process is gone — the test drive crashed the client".into());
        }
        let c = get(shootctl, "/ctx", 10);
        if c.contains("FrameAskYesNo") {
            let _ = get(shootctl, "/yes", 10);
        }
        if ctx(shootctl) == Some(3) {
            std::thread::sleep(Duration::from_millis(1000));
            if ctx(shootctl) == Some(3) {
                let probe = get(shootctl, car_route(), 15);
                if let Some(l) = probe.lines().find(|l| !l.starts_with('#') && !l.starts_with("wall_ms") && l.split('\t').count() > 4) {
                    let c: Vec<String> = l.split('\t').map(String::from).collect();
                    // the first car row ~1 s into the playground; read again once it has settled
                    std::thread::sleep(Duration::from_millis(2500));
                    let again = get(shootctl, car_route(), 15);
                    let c2: Vec<String> = again.lines().find(|l| !l.starts_with('#') && !l.starts_with("wall_ms") && l.split('\t').count() > 4).map(|l| l.split('\t').map(String::from).collect()).unwrap_or(c);
                    car = format!("{} {} {}", c2[2], c2[3], c2[4]);
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("  {name}: car at [{car}] (playground after {:.1} s)", p0.elapsed().as_secs_f64());
    Ok(car)
}

pub fn bake_run(args: &[String]) -> Result<(), String> {
    let f = |k: &str| tmmaps::cli::flag(args, k).map(String::from);
    let maps: Vec<String> = f("--maps").ok_or("bake-run needs --maps A,B,…")?.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let quality: u32 = f("--quality").and_then(|q| q.parse().ok()).unwrap_or(4);
    let max_maps: usize = f("--max-maps").and_then(|q| q.parse().ok()).unwrap_or(4).max(1);
    let report = PathBuf::from(f("--report").ok_or("bake-run needs --report R.tsv")?);
    let done = f("--done").map(PathBuf::from);
    let shootctl = f("--shootctl").unwrap_or_else(|| format!("{BOX_TOOLS}/shootctl"));
    let plugin_src = PathBuf::from(f("--stage-plugin").unwrap_or_else(|| QUARANTINE_PLUGIN.into()));
    let load_timeout = Duration::from_secs(f("--load-timeout").and_then(|s| s.parse().ok()).unwrap_or(420));
    let compute_timeout = Duration::from_secs(f("--compute-timeout").and_then(|s| s.parse().ok()).unwrap_or(1800));
    let startcheck = tmmaps::cli::has(args, "--startcheck");
    let check_only = tmmaps::cli::has(args, "--check-only");
    // --load-wait S: how long a /playmap may take to show a playground before it counts as the hang (100)
    let load_wait = Duration::from_secs(f("--load-wait").and_then(|s| s.parse().ok()).unwrap_or(100));
    let shots: usize = f("--shots").and_then(|s| s.parse().ok()).unwrap_or(0);
    let shot_every_ms: u64 = f("--shot-every-ms").and_then(|s| s.parse().ok()).unwrap_or(4000);
    let route = car_route_arg(f("--car-route").as_deref())?;
    let _ = CAR_ROUTE.set(route);
    if std::env::var("TM_LOCK_TOKEN").map(|t| t.is_empty()).unwrap_or(true) {
        return Err("no TM_LOCK_TOKEN in the environment — run this under `tmdrive run --purpose … -- tinyctl bake-run …`".into());
    }
    let result = (|| -> Result<String, String> {
        let _plugin = StagedPlugin::place(&plugin_src)?;
        let mut rows = String::from("map\tsaved\tverdict\tcompute_s\tcar\n");
        let mut game: Option<MyGame> = None;
        let mut in_game = 0usize;
        let mut ok = 0usize;
        let mut queue: std::collections::VecDeque<(String, u32)> = maps.iter().map(|m| (m.clone(), 1u32)).collect();
        while let Some((m, attempt)) = queue.pop_front() {
            let m = &m;
            if game.as_ref().map(|g| !g.alive()).unwrap_or(false) {
                eprintln!("  the game died — relaunching");
                game = None;
            }
            if in_game >= max_maps {
                eprintln!("  {in_game} maps in this game — a fresh one (the client leaks across loads)");
                game = None;
            }
            // a game that died after its last map (on the way to the menu) is no game; Steam
            // counts it as running for a while after the crash (the next launch then hangs as
            // the launcher stub), so the relaunch waits 30 s
            if game.as_ref().map(|g| !g.alive()).unwrap_or(false) {
                eprintln!("  the game is gone — a fresh one in 30 s");
                game = None;
                std::thread::sleep(Duration::from_secs(30));
            }
            if game.is_none() {
                // three launch attempts (a cold Ubisoft launcher chain after a by-PID kill can run past
                // 240 s; 2026-10-02 the third launch of a run answered no /ping in 240 s and the run died
                // with its report unread); a run that cannot get a game marks the rest FAILED and returns
                let mut launched = None;
                let mut last_err = String::new();
                for attempt in 1..=3 {
                    let t0 = Instant::now();
                    match MyGame::launch(&shootctl, Duration::from_secs(400)).and_then(|g| { g.to_menu()?; g.ready()?; Ok(g) }) {
                        Ok(g) => {
                            eprintln!("  game pid {} up and at the menu in {:.0} s (attempt {attempt})", g.pid, t0.elapsed().as_secs_f64());
                            launched = Some(g);
                            break;
                        }
                        Err(e) => {
                            eprintln!("  launch attempt {attempt} failed: {e}");
                            last_err = e;
                            for pid in game_pids().unwrap_or_default() {
                                kill_pid(pid);
                            }
                            std::thread::sleep(Duration::from_secs(30));
                        }
                    }
                }
                match launched {
                    Some(g) => {
                        game = Some(g);
                        in_game = 0;
                    }
                    None => {
                        rows.push_str(&format!("{m}\t-\tFAILED no game after 3 launches: {}\t-\t-\n", last_err.replace('\t', " ").lines().next().unwrap_or("")));
                        for (rest, _) in queue.drain(..) {
                            rows.push_str(&format!("{rest}\t-\tFAILED no game (run aborted)\t-\t-\n"));
                        }
                        std::fs::write(&report, &rows).map_err(|e| format!("{}: {e}", report.display()))?;
                        return Err(format!("no game after 3 launches: {last_err}"));
                    }
                }
            }
            let g = game.as_ref().unwrap();
            let row = match bake_one(g, m, quality, load_timeout, compute_timeout, startcheck || check_only, check_only, load_wait, shots, shot_every_ms) {
                Ok((_, _, car)) if car.starts_with("NO VEHICLE") && attempt == 1 => {
                    // the load stalled: a fresh game and one more try before the verdict
                    eprintln!("  {m}: no playground on attempt 1 — a fresh game, retrying once");
                    game = None;
                    queue.push_front((m.clone(), 2));
                    continue;
                }
                Ok((saved, secs, car)) => {
                    if car.starts_with("NO VEHICLE") {
                        game = None;
                    }
                    if check_only {
                        // closed by PID right after the check (no menu trip, see bake_one), then
                        // 25 s for Steam to count it gone before the next launch
                        game = None;
                        std::thread::sleep(Duration::from_secs(25));
                    }
                    ok += 1;
                    format!("{m}\t{saved}\tok\t{secs:.0}\t{car}\n")
                }
                Err(e) => {
                    eprintln!("  {m}: FAILED: {e}");
                    // a failed map leaves the game in an unknown state: the next map gets a fresh one
                    // (after 30 s when it died: Steam still counts a crashed game as running)
                    let dead = game.as_ref().map(|g| !g.alive()).unwrap_or(false);
                    game = None;
                    if dead {
                        std::thread::sleep(Duration::from_secs(30));
                    }
                    format!("{m}\t-\tFAILED {}\t-\t-\n", e.replace('\t', " ").lines().next().unwrap_or(""))
                }
            };
            in_game += 1;
            rows.push_str(&row);
            std::fs::write(&report, &rows).map_err(|e| format!("{}: {e}", report.display()))?;
        }
        drop(game);
        Ok(format!("{ok} of {} maps baked", maps.len()))
    })();
    let text = match &result {
        Ok(s) => format!("OK\t{s}\n"),
        Err(e) => format!("FAIL\t{e}\n"),
    };
    print!("{text}");
    if let Some(d) = done {
        let tmp = d.with_extension("tmp");
        std::fs::write(&tmp, &text).and_then(|_| std::fs::rename(&tmp, &d)).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    result.map(|_| ())
}

/// The devserver half: groups of the manifest through one `bake-run` each.
pub fn lightmap_run(args: &[String]) -> Result<(), String> {
    let f = |k: &str| tmmaps::cli::flag(args, k).map(String::from);
    let manifest = PathBuf::from(f("--manifest").ok_or("lightmap-run needs --manifest M.tsv (copy, shipped, out, name)")?);
    let quality = f("--quality").unwrap_or_else(|| "4".into());
    let group: usize = f("--group").and_then(|v| v.parse().ok()).unwrap_or(4).max(1);
    let report = PathBuf::from(f("--report").unwrap_or_else(|| manifest.with_extension("run-report.tsv").display().to_string()));
    let box_tinyctl = f("--box-tinyctl").unwrap_or_else(|| "/home/vjeux/shoot/fall2026/tinyctl-fall".into());
    let box_tmdrive = f("--box-tmdrive").unwrap_or_else(|| format!("{BOX_TOOLS}/tmdrive"));
    let stage_plugin = f("--stage-plugin").unwrap_or_else(|| QUARANTINE_PLUGIN.into());
    let purpose = f("--purpose").unwrap_or_else(|| "editor lightmap bakes (tinyctl lightmap-run)".into());
    // --startcheck [--tolerance M]: the client's car position read in the same editor session
    // (the test drive) and compared with the shipped map's Spawn placement — `tinyctl startcheck`'s
    // rule (12 m default; a scale-k start block spawns at (16, 2, 16)·k from its item: 52/76/100 for ×2/×3/×4)
    let startcheck = tmmaps::cli::has(args, "--startcheck") || tmmaps::cli::has(args, "--check-only");
    let check_only = tmmaps::cli::has(args, "--check-only");
    // --reduced [--reduced-veget]: the bake copy goes to the editor REDUCED (the stock
    // vegetation clusters, the light-carrying items (+ our AV statics) dropped — the maps
    // whose full copy kills the client's lightmapper, GreenCoast here), and the saved
    // lightmap is transplanted by the kept list (`lmtool transplant --kept`)
    let reduced = tmmaps::cli::has(args, "--reduced");
    let reduced_veget = tmmaps::cli::has(args, "--reduced-veget");
    let reduced_max_items: usize = f("--reduced-max-items").and_then(|v| v.parse().ok()).unwrap_or(0);
    let tolerance: f32 = f("--tolerance").and_then(|v| v.parse().ok()).unwrap_or(12.0);
    let text = std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let rows: Vec<Vec<String>> = text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#') && !l.starts_with("copy\t")).map(|l| l.split('\t').map(String::from).collect()).collect();
    if !report.exists() {
        std::fs::write(&report, "copy\tout\tverdict\tcompute_s\twall_s\tout_bytes\tstart\n").map_err(|e| format!("{}: {e}", report.display()))?;
    }
    let wsx = Wsx::new(args);
    // --check-only: every row whose OUT (the lit file) exists is checked (the file pushed is the lit
    // file itself, nothing is baked or transplanted); otherwise the rows still without an OUT are baked
    let todo: Vec<&Vec<String>> = rows.iter().filter(|r| r.len() >= 4 && (Path::new(&r[2]).exists() == check_only)).collect();
    println!("{} of {} maps to bake, groups of {group}", todo.len(), rows.len());
    let mut failed = 0usize;
    for (gi, chunk) in todo.chunks(group).enumerate() {
        let t0 = Instant::now();
        let tag = format!("lr{}-{gi}", std::process::id());
        // the bake copies: a fresh uid (the game caches lightmaps by uid), no editor password
        let mut remote_maps: Vec<String> = Vec::new();
        let mut copies: Vec<(PathBuf, &Vec<String>)> = Vec::new();
        for (k, r) in chunk.iter().enumerate() {
            let (copy, _shipped, out, _name) = (&r[0], &r[1], &r[2], &r[3]);
            if let Some(p) = Path::new(out).parent() {
                std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
            }
            let bake_copy = Path::new(out).with_extension(if check_only { "checkcopy.Map.Gbx" } else { "bakecopy.Map.Gbx" });
            if check_only {
                // a play-load check wants the file AS IT SHIPS: no uid patch, no password change
                // (a source map's body refused the uid splice, 2026-10-02)
                std::fs::copy(out, &bake_copy).map_err(|e| format!("{out} -> {}: {e}", bake_copy.display()))?;
                let stem: String = Path::new(out).file_name().unwrap_or_default().to_string_lossy().trim_end_matches(".Map.Gbx").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
                let remote = format!("{STAGE}/{tag}-{stem}.Map.Gbx");
                println!("[group {gi}] pushing {} → {remote}", bake_copy.display());
                wsx.push(&bake_copy, &remote)?;
                remote_maps.push(remote);
                copies.push((bake_copy, r));
                continue;
            }
            let mut source_for_copy = PathBuf::from(copy);
            if reduced && !check_only {
                let red0 = Path::new(out).with_extension("reduced0.Map.Gbx");
                let (kept_path, kept_n, dropped) = crate::lightmap::reduced_copy_n(Path::new(copy), Path::new(out), &red0, reduced_veget, reduced_max_items)?;
                println!("[group {gi}] {copy}: reduced copy = {kept_n} items kept, {dropped} dropped (kept list {})", kept_path.display());
                source_for_copy = red0;
            }
            let mut m = tmmaps::map::MapFile::load(&source_for_copy);
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
            let old_uid = tmmaps::header::read(copy).map(|h| h.uid).unwrap_or_default();
            let fresh = crate::lightmap::fresh_uid_like(&old_uid, (nanos + k as u32 * 7919) % 100_000_000, (nanos / 7 + gi as u32) % 100_000_000);
            // the uid is an Id-table rename, the password removal a splice: two writes (a Nadeo
            // source with a password chunk — Hugo's STT Center check copies, 2026-10-02)
            m.set_map_uid(&fresh);
            m.write_to(&bake_copy).map_err(|e| format!("{}: {e}", bake_copy.display()))?;
            let mut m = tmmaps::map::MapFile::load(&bake_copy);
            m.remove_password();
            m.write_to(&bake_copy).map_err(|e| format!("{}: {e}", bake_copy.display()))?;
            let stem: String = Path::new(out).file_name().unwrap_or_default().to_string_lossy().trim_end_matches(".Map.Gbx").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            let remote = format!("{STAGE}/{tag}-{stem}.Map.Gbx");
            println!("[group {gi}] pushing {} → {remote}", bake_copy.display());
            wsx.push(&bake_copy, &remote)?;
            remote_maps.push(remote);
            copies.push((bake_copy, r));
        }
        let r_report = format!("{STAGE}/{tag}.report.tsv");
        let r_done = format!("{STAGE}/{tag}.done");
        let r_log = format!("{STAGE}/{tag}.log");
        // the box-side bake-run's arguments and environment (one list for both forms below)
        let mut bake_args: Vec<String> = vec!["bake-run".into(), "--maps".into(), remote_maps.join(","), "--quality".into(), quality.clone(), "--max-maps".into(), group.to_string(), "--stage-plugin".into(), stage_plugin.clone(), "--report".into(), r_report.clone(), "--done".into(), r_done.clone()];
        if startcheck {
            bake_args.push("--startcheck".into());
        }
        if check_only {
            bake_args.push("--check-only".into());
        }
        // --load-timeout S / --compute-timeout S ride through to the box side (tiny 22's 21k items
        // did not open in the default 420 s, 2026-10-01)
        for k in ["--load-timeout", "--compute-timeout", "--load-wait", "--shots", "--shot-every-ms", "--car-route", "--shootctl"] {
            if let Some(v) = f(k) {
                bake_args.push(k.into());
                bake_args.push(v);
            }
        }
        // --frames DIR (box-side /mnt/c path): check-only takes a playground screenshot per map there
        let mut bake_env: Vec<(String, String)> = Vec::new();
        if let Some(dir) = f("--frames") {
            bake_env.push(("BAKE_RUN_FRAMES".into(), dir));
            if let Some(v) = f("--frame-at-ms") {
                bake_env.push(("BAKE_RUN_FRAME_AT_MS".into(), v));
            }
            if let Some(v) = f("--frame-shots") {
                bake_env.push(("BAKE_RUN_FRAME_SHOTS".into(), v));
            }
        }
        if let Some(v) = f("--reverse-ms") {
            bake_env.push(("BAKE_RUN_REVERSE_MS".into(), v));
        }
        // --drive-ms N [--drive-shots K] (with --frames): the accelerator held N ms after the static frames,
        // K frames during the drive (bake_one's BAKE_RUN_DRIVE_MS)
        if let Some(v) = f("--drive-ms") {
            bake_env.push(("BAKE_RUN_DRIVE_MS".into(), v));
        }
        if let Some(v) = f("--drive-shots") {
            bake_env.push(("BAKE_RUN_DRIVE_SHOTS".into(), v));
        }
        // --tmdrive-wait S: `tmdrive run --wait S` — a box another session holds is waited for up to
        // S seconds, then the group fails as BOX BUSY (tmdrive's exit 75) instead of hanging
        let tmdrive_wait = f("--tmdrive-wait");
        println!("[group {gi}] one hold for {} maps …", remote_maps.len());
        let done = if wsx.is_local() {
            // ON THE BOX (`--wsx local`, the club sync): tmdrive run in the foreground, its exit read
            // directly — a refused hold is a verdict, not a missing done file
            let _ = std::fs::remove_file(&r_done);
            let log_f = std::fs::File::create(&r_log).map_err(|e| format!("{r_log}: {e}"))?;
            let log_e = log_f.try_clone().map_err(|e| e.to_string())?;
            let mut c = Command::new(&box_tmdrive);
            c.arg("run");
            if let Some(w) = &tmdrive_wait {
                c.arg("--wait").arg(w);
            }
            c.arg("--purpose").arg(&purpose).arg("--").arg(&box_tinyctl).args(&bake_args).envs(bake_env.iter().map(|(k, v)| (k.as_str(), v.as_str()))).stdin(std::process::Stdio::null()).stdout(log_f).stderr(log_e);
            let st = c.status().map_err(|e| format!("{box_tmdrive}: {e}"))?;
            match std::fs::read_to_string(&r_done) {
                Ok(d) if d.starts_with("OK") => d,
                Ok(d) => format!("FAIL\t{}", d.trim()),
                Err(_) if st.code() == Some(75) => format!("FAIL\tBOX BUSY: tmdrive refused the hold (another session holds the game){}", tmdrive_wait.as_ref().map(|w| format!(" after waiting {w} s")).unwrap_or_default()),
                Err(_) => {
                    let tail = std::fs::read_to_string(&r_log).unwrap_or_default();
                    let tail: Vec<&str> = tail.lines().rev().take(8).collect();
                    format!("FAIL\ttmdrive run exited {st} without a done file: {}", tail.into_iter().rev().collect::<Vec<_>>().join(" | "))
                }
            }
        } else {
            let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
            let env_s: String = if bake_env.is_empty() { String::new() } else { format!("env {} ", bake_env.iter().map(|(k, v)| format!("{k}={}", q(v))).collect::<Vec<_>>().join(" ")) };
            let cmd = format!(
                "rm -f '{r_done}'; nohup setsid {env_s}{box_tmdrive} run{} --purpose {} -- {box_tinyctl} {} > '{r_log}' 2>&1 < /dev/null &",
                tmdrive_wait.as_ref().map(|w| format!(" --wait {w}")).unwrap_or_default(),
                q(&purpose),
                bake_args.iter().map(|a| q(a)).collect::<Vec<_>>().join(" ")
            );
            // the pushed binary's exec bit does not survive `wsx push` (2026-10-01: "Permission denied" from tmdrive run)
            wsx.sh(&format!("chmod +x '{box_tinyctl}'"))?;
            wsx.sh(&cmd)?;
            match wsx.wait_done(&r_done, &r_log, Duration::from_secs(3600 * 2), &format!("bake-run group {gi}")) {
                Ok(d) => d,
                Err(e) => {
                    // the box side failed as a whole (no game, a panic): the rows it did write still count
                    println!("[group {gi}] box run FAILED: {} — reading what it reported", e.lines().next().unwrap_or(""));
                    format!("FAIL\t{e}")
                }
            }
        };
        println!("[group {gi}] {}", done.trim());
        let rep = wsx.cat(&r_report).unwrap_or_default();
        for (bake_copy, r) in &copies {
            let (copy, shipped, out, _name) = (&r[0], &r[1], &r[2], &r[3]);
            let stem: String = Path::new(out).file_name().unwrap_or_default().to_string_lossy().trim_end_matches(".Map.Gbx").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            let remote = format!("{STAGE}/{tag}-{stem}.Map.Gbx");
            let row = rep.lines().find(|l| l.starts_with(&format!("{remote}\t")));
            let (saved, verdict, secs, car) = match row {
                Some(l) => {
                    let c: Vec<&str> = l.split('\t').collect();
                    (c.get(1).unwrap_or(&"-").to_string(), c.get(2).unwrap_or(&"-").to_string(), c.get(3).unwrap_or(&"-").to_string(), c.get(4).unwrap_or(&"-").to_string())
                }
                None => ("-".into(), "FAILED no report row".into(), "-".into(), "-".into()),
            };
            // the start check against the SHIPPED map's start placement
            let start = if !startcheck {
                "-".to_string()
            } else {
                let nums: Vec<f32> = car.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                let sm = tmmaps::map::MapFile::load(Path::new(shipped));
                // the start: an ITEM's position (the tiny/giant builds), else a START BLOCK's cell
                // centre (a block-built map — Hugo's STT Center maps, 2026-10-02: RoadTechStart /
                // PlatformTechStart in a 32 m cell, the car on the block's top: y = 8·cy + ground + 2).
                // The start is the Spawn — or, on a MULTILAP map (no Spawn), the StartFinish line the car
                // starts on (`map::START_TAGS`; BTC 2026 - 05's RoadDirtMultilap, 2026-12-09)
                let spawn: Option<([f32; 3], f32)> = sm.start_item().map(|sp| (sp.pos, tolerance)).or_else(|| {
                    let coll = sm.body_collections().map(|c| c[0].1).unwrap_or(26);
                    sm.start_block().map(|b| match b.free_pos {
                        Some(p) => ([p[0] + 16.0, p[1] + 2.0, p[2] + 16.0], tolerance.max(24.0)),
                        None => {
                            let (cx, cy, cz) = b.coords();
                            ([cx as f32 * 32.0 + 16.0, cy as f32 * 8.0 + tmmaps::map::ground_y(coll) + 2.0, cz as f32 * 32.0 + 16.0], tolerance.max(24.0))
                        }
                    })
                });
                let what = sm.start_tag().unwrap_or("Spawn");
                match (nums.len() == 3, spawn) {
                    (true, Some((sp, tol))) => {
                        let d = ((nums[0] - sp[0]).powi(2) + (nums[1] - sp[1]).powi(2) + (nums[2] - sp[2]).powi(2)).sqrt();
                        if d <= tol { format!("PASS {d:.1} m") } else { failed += 1; format!("FAIL {d:.1} m from the {what} (tolerance {tol})") }
                    }
                    (true, None) => { failed += 1; "FAIL no start placement (Spawn / StartFinish)".to_string() }
                    (false, _) => { failed += 1; format!("FAIL no car ({car})") }
                }
            };
            let mut out_bytes = 0u64;
            let verdict = if check_only {
                // the shots, scaled on the box (ffmpeg) and pulled next to the report
                if f("--shots").is_some() && verdict == "ok" {
                    // the box side names the folder after the PUSHED file (tag-stem)
                    let dir = format!("{SHOTS}/{tag}-{stem}");
                    let local = report.with_file_name(format!("shots-{stem}"));
                    let _ = std::fs::create_dir_all(&local);
                    let n: usize = f("--shots").and_then(|s| s.parse().ok()).unwrap_or(0);
                    for k in 0..n {
                        let _ = wsx.sh(&format!("\"{}\" -nostdin -y -loglevel error -i {} -vf scale=1280:-1 -q:v 4 {}; true", crate::play::BOX_FFMPEG, crate::wsx::to_win(&format!("{dir}/shot-{k}.png")), crate::wsx::to_win(&format!("{dir}/shot-{k}.jpg"))));
                        match wsx.pull(&format!("{dir}/shot-{k}.jpg"), &local.join(format!("shot-{k}.jpg"))) {
                            Ok(b) => println!("[group {gi}] {copy}: shot {k} → {} ({b} B)", local.join(format!("shot-{k}.jpg")).display()),
                            Err(e) => println!("[group {gi}] {copy}: shot {k} not pulled: {e}"),
                        }
                    }
                }
                if verdict == "ok" { out_bytes = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0); "checked".to_string() } else { failed += 1; verdict }
            } else if verdict == "ok" && saved != "-" {
                let resaved = Path::new(out).with_extension("resaved.Map.Gbx");
                let finish = |resaved: &Path| -> Result<(), String> {
                    if reduced {
                        crate::lightmap::transplant_kept(resaved, Path::new(shipped), &Path::new(out).with_extension("kept"), Path::new(out))
                    } else {
                        crate::lightmap::finish_from_resaved(bake_copy, resaved, Path::new(copy), Path::new(shipped), Path::new(out))
                    }
                };
                match wsx.pull(&saved, &resaved).and_then(|_| finish(&resaved)) {
                    Ok(()) => {
                        out_bytes = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0);
                        let _ = wsx.sh(&format!("rm -f '{saved}'"));
                        "ok".to_string()
                    }
                    Err(e) => {
                        failed += 1;
                        format!("FAILED transplant: {}", e.lines().next().unwrap_or(""))
                    }
                }
            } else {
                failed += 1;
                verdict
            };
            let _ = wsx.sh(&format!("rm -f '{remote}'"));
            println!("[group {gi}] {copy}: {verdict} ({secs} s compute; start {start})");
            let line = format!("{copy}\t{out}\t{verdict}\t{secs}\t{:.0}\t{out_bytes}\t{start}\n", t0.elapsed().as_secs_f64());
            let mut fh = std::fs::OpenOptions::new().append(true).open(&report).map_err(|e| format!("{}: {e}", report.display()))?;
            std::io::Write::write_all(&mut fh, line.as_bytes()).map_err(|e| e.to_string())?;
        }
    }
    if failed > 0 {
        return Err(format!("{failed} map(s) failed — see {}", report.display()));
    }
    Ok(())
}

/// `tinyctl box-wait [--poll 300] [--timeout 36000] [--quiet-s 20]` — block until the
/// render box is free for us: `tmdrive status` FREE or DEAD(lease expired) AND no
/// Trackmania.exe in `tasklist` (fail-closed: a tasklist answer without its header, or
/// an unreadable status, counts as BUSY). A game that is running but held by nobody is
/// vjeux's own: wait, never touch it. Two consecutive free probes `--quiet-s` apart are
/// required (a lane releasing between two loads is not "free"). Prints one line per
/// state change; exit 0 when free, 1 on the timeout.
pub fn box_wait(args: &[String]) -> Result<(), String> {
    let f = |k: &str| tmmaps::cli::flag(args, k).map(String::from);
    let poll = Duration::from_secs(f("--poll").and_then(|v| v.parse().ok()).unwrap_or(300));
    let timeout = Duration::from_secs(f("--timeout").and_then(|v| v.parse().ok()).unwrap_or(36_000));
    let quiet = Duration::from_secs(f("--quiet-s").and_then(|v| v.parse().ok()).unwrap_or(20));
    let wsx = Wsx::new(args);
    let probe = || -> (bool, String) {
        let out = match wsx.sh(&format!("{BOX_TOOLS}/tmdrive status 2>&1 | head -1; echo ---; /mnt/c/Windows/System32/tasklist.exe /FI \"IMAGENAME eq Trackmania.exe\" 2>&1 | tr -d '\\r'; true")) {
            Ok(o) => o,
            Err(e) => return (false, format!("probe failed: {e}")),
        };
        let (status, tasks) = out.split_once("---").unwrap_or(("", ""));
        let status = status.trim();
        let lock_free = status.starts_with("FREE") || status.starts_with("DEAD");
        // fail-closed: tasklist must answer with its header or the "No tasks" line
        let no_game = tasks.contains("No tasks are running");
        let game_listed = tasks.contains("Trackmania.exe");
        let valid = no_game || (game_listed && tasks.contains("Image Name"));
        if !valid {
            return (false, format!("tasklist answer invalid ({}); lock: {}", tasks.trim().chars().take(60).collect::<String>(), status.chars().take(80).collect::<String>()));
        }
        (lock_free && no_game, format!("lock: {} | game: {}", status.chars().take(90).collect::<String>(), if no_game { "none" } else { "RUNNING" }))
    };
    let t0 = Instant::now();
    let mut last = String::new();
    loop {
        let (free, desc) = probe();
        if desc != last {
            println!("[{:>5.0}s] {}", t0.elapsed().as_secs_f64(), desc);
            last = desc;
        }
        if free {
            std::thread::sleep(quiet);
            let (again, desc2) = probe();
            if again {
                println!("[{:>5.0}s] FREE twice {quiet:?} apart — go", t0.elapsed().as_secs_f64());
                return Ok(());
            }
            println!("[{:>5.0}s] not free on the second look: {desc2}", t0.elapsed().as_secs_f64());
        }
        if t0.elapsed() > timeout {
            return Err(format!("the box did not become free in {} s (last: {last})", timeout.as_secs()));
        }
        std::thread::sleep(poll);
    }
}

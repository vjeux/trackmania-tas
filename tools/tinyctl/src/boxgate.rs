//! `tinyctl box-gate [--idle-secs N] [--allow NAME,..] [--twice] [--lock-free TMDRIVE] [--wait S --every E]
//! [--inputidle EXE] [--inputidle-state FILE]` — may an agent launch the game on the box now? ONE fail-closed
//! check before any launch. Exit 3 on refusal with the reasons; exit 0 prints the census.
//!
//! ⛔ vjeux's INPUT RULE decides, and only it:
//! - 2026-10-04 16:24 PT: "Can you implement a check for me using the machine, needs to have
//!   keyboard/mouse/controller in the past minute. Nobody has been using the machine most of the day."
//! - 2026-10-05: "the check is not to do wrong screen capture, it is to check if you can use the machine".
//! - 2026-12-15 13:22 PT, after a parked Minecraft held the Altered BIG Cup sync for two days: "We built an
//!   entire system so if the box is idle even if minecraft is up, we can take over".
//!
//! So:
//! - BUSY = keyboard, mouse or controller input within --idle-secs (default 300), as the box's own
//!   `inputidle.exe status` reads it (tools/inputidle). A fresh clock with nothing moving is an app pumping
//!   it, not a person: the exe watches a few seconds and answers free.
//! - BUSY = `--lock-free TMDRIVE` and another session's live tmdrive hold (agents take turns).
//! - BUSY = the input check cannot run (an unknown box is never ours to take).
//! - A running game (Hades2, Minecraft/javaw, …) or a windowed app outside the allowlist is a FACT, logged on
//!   the census line, never a veto. The 10-17 version vetoed on both; that regressed the rule (the 10-19 fix,
//!   a2dbd8a4 "process facts back to informational", lived only on the box's local fix4 branches) and held
//!   the sync's 2 h waits on an idle box with Minecraft open on Dec 13 and Dec 14.
use std::process::Command;

const FOREIGN_GAME_PREFIXES: &[&str] = &["Hades2", "Hades", "Minecraft", "javaw", "Diablo", "Wow", "Overwatch", "Baldur", "Cyberpunk", "Fortnite", "VALORANT", "cs2", "csgo", "dota2", "RocketLeague", "eldenring", "Palworld", "Satisfactory", "Factorio", "FortniteClient", "LeagueClient", "League of Legends", "r5apex", "GTA5", "RDR2", "witcher3", "Starfield", "Skyrim", "FactoryGame", "Stardew", "Terraria", "Celeste", "Hollow", "Balatro", "Helldivers", "Deadlock", "Marvel", "Civilization", "stellaris", "eu4", "hoi4", "ck3", "Battle.net", "EpicGamesLauncher", "GalaxyClient"];
const WINDOW_ALLOW: &[&str] = &["Trackmania", "Openplanet", "Discord", "RenderDoc", "TextInputHost", "csrss", "explorer", "ApplicationFrameHost", "SystemSettings", "ShellExperienceHost", "SearchHost", "StartMenuExperienceHost", "Widgets", "msedgewebview2", "SecurityHealthSystray", "OneDrive", "steam", "steamwebhelper", "NVIDIA Overlay", "NVIDIA Share", "nvcontainer", "RtkAudUService64", "WindowsTerminal", "conhost", "powershell", "cmd", "wsl", "wslhost", "sihost", "taskhostw", "dwm", "LockApp", "Notepad"];

/// The box's own input check (tools/inputidle) and its controller sampler's state file.
pub const INPUTIDLE: &str = "/mnt/c/Users/vjeux/inputidle.exe";
pub const INPUTIDLE_STATE: &str = "C:/Users/vjeux/inputidle-pad.txt";

fn f(rest: &[String], k: &str) -> Option<String> {
    rest.iter().position(|a| a == k).and_then(|i| rest.get(i + 1).cloned())
}

/// What runs on the box: FACTS for the log, never a veto (see the module doc).
#[derive(Debug, Clone, Default)]
pub struct Census {
    pub foreign: Vec<String>,
    pub windows: Vec<(String, String)>,
    pub idle_secs: Option<f64>,
}

pub fn census(allow: &[String]) -> Result<Census, String> {
    let o = Command::new("/mnt/c/Windows/System32/tasklist.exe").output().map_err(|e| format!("tasklist.exe: {e}"))?;
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    if !text.contains("Image Name") {
        return Err("tasklist probe INVALID (no header)".into());
    }
    let mut foreign = Vec::new();
    for line in text.lines().skip(3) {
        let name = line.split_whitespace().next().unwrap_or("");
        let stem = name.trim_end_matches(".exe");
        if FOREIGN_GAME_PREFIXES.iter().any(|p| stem.to_ascii_lowercase().starts_with(&p.to_ascii_lowercase())) && !allow.iter().any(|a| a.eq_ignore_ascii_case(stem)) {
            foreign.push(name.to_string());
        }
    }
    foreign.sort();
    foreign.dedup();
    // windowed apps
    let ps = "Get-Process | Where-Object { $_.MainWindowTitle -ne '' } | ForEach-Object { $_.ProcessName + \"`t\" + $_.MainWindowTitle }";
    let o = Command::new("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe").args(["-NoProfile", "-Command", ps]).output().map_err(|e| format!("powershell: {e}"))?;
    let mut windows = Vec::new();
    for line in String::from_utf8_lossy(&o.stdout).lines() {
        let line = line.trim_end_matches('\r');
        let Some((proc_name, title)) = line.split_once('\t') else { continue };
        let ok = WINDOW_ALLOW.iter().any(|a| proc_name.eq_ignore_ascii_case(a)) || allow.iter().any(|a| a.eq_ignore_ascii_case(proc_name));
        if !ok {
            windows.push((proc_name.to_string(), title.to_string()));
        }
    }
    // last input age (GetLastInputInfo), seconds — a fact for the log; the verdict is inputidle's
    let ps2 = "Add-Type @'\nusing System; using System.Runtime.InteropServices;\npublic class LI { [StructLayout(LayoutKind.Sequential)] public struct LASTINPUTINFO { public uint cbSize; public uint dwTime; }\n [DllImport(\"user32.dll\")] public static extern bool GetLastInputInfo(ref LASTINPUTINFO plii);\n public static uint Age() { LASTINPUTINFO li = new LASTINPUTINFO(); li.cbSize = (uint)Marshal.SizeOf(li); GetLastInputInfo(ref li); return ((uint)Environment.TickCount - li.dwTime); } }\n'@\n[LI]::Age()";
    let o = Command::new("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe").args(["-NoProfile", "-Command", ps2]).output().map_err(|e| format!("powershell: {e}"))?;
    let idle_secs = String::from_utf8_lossy(&o.stdout).trim().parse::<f64>().ok().map(|ms| ms / 1000.0);
    Ok(Census { foreign, windows, idle_secs })
}

/// One reading of `inputidle.exe status --window-s W`: `verdict=free|busy kbm_idle_s=N [clock=app-pumped]
/// pad_idle_s=… pads=K pointer_moved=… window_changed=… fg=<exe> "<title>"`.
#[derive(Debug, Clone)]
pub struct InputReading {
    pub free: bool,
    pub kbm_idle_s: Option<f64>,
    pub pad_busy: bool,
    pub moved: bool,
    pub line: String,
}

pub fn input_reading(exe: &str, state: &str, window_s: f64) -> Result<InputReading, String> {
    let window = format!("{window_s:.0}");
    let o = Command::new(exe).args(["status", "--window-s", &window, "--state", state]).output().map_err(|e| format!("{exe}: {e}"))?;
    parse_reading(&format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)), window_s)
}

pub fn parse_reading(out: &str, window_s: f64) -> Result<InputReading, String> {
    let line = out.lines().find(|l| l.contains("verdict=")).map(|l| l.trim().to_string()).ok_or_else(|| format!("inputidle gave no verdict line: {}", out.trim().chars().take(200).collect::<String>()))?;
    if line.contains("verdict=error") {
        return Err(line);
    }
    let field = |k: &str| line.split_whitespace().find_map(|w| w.strip_prefix(k)).map(|v| v.trim_matches('"').to_string());
    let num = |k: &str| field(k).and_then(|v| v.parse::<f64>().ok());
    Ok(InputReading {
        free: line.contains("verdict=free"),
        kbm_idle_s: num("kbm_idle_s="),
        pad_busy: num("pad_idle_s=").map(|p| p < window_s).unwrap_or(false),
        moved: field("pointer_moved=").as_deref() == Some("true") || field("window_changed=").as_deref() == Some("true"),
        line: line.clone(),
    })
}

/// The verdict: the refusal reasons (empty = FREE), and the facts noted on a free box. `lock` is the
/// tmdrive status line when --lock-free was asked. Running games and windows never refuse (module doc).
pub fn decide(facts: &Census, input: &Result<InputReading, String>, lock: Option<&str>) -> (Vec<String>, Option<String>) {
    let mut reasons = Vec::new();
    match input {
        Ok(r) if r.free => {}
        Ok(r) => reasons.push(format!("A PERSON AT THE BOX (keyboard, mouse or controller input in the window): {}", r.line)),
        Err(e) => reasons.push(format!("THE INPUT CHECK COULD NOT RUN (an unknown box is never ours to take): {e}")),
    }
    if let Some(st) = lock {
        if !(st.starts_with("FREE") || st.starts_with("DEAD(")) {
            reasons.push(format!("THE RENDER LOCK IS HELD: {}", st.chars().take(120).collect::<String>()));
        }
    }
    let mut open: Vec<String> = facts.foreign.clone();
    open.extend(facts.windows.iter().map(|(p, t)| format!("{p} ({t})")));
    let noted = (!open.is_empty()).then(|| format!("open on the box, not a veto (vjeux's input rule): {}", open.join(", ")));
    (reasons, noted)
}

/// `--lock-free TMDRIVE`: the render lock must be FREE (or dead-reclaimable) too — another
/// session's live hold refuses.
fn lock_state(tmdrive: &str) -> Result<String, String> {
    let o = Command::new(tmdrive).arg("status").output().map_err(|e| format!("{tmdrive}: {e}"))?;
    Ok(String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim().to_string())
}

/// One check → the refusal reasons (empty = FREE), the census line printed.
fn check(allow: &[String], idle_min: f64, lock: Option<&str>, exe: &str, state: &str) -> Result<Vec<String>, String> {
    let facts = census(allow).unwrap_or_else(|e| {
        println!("  census failed ({e}): no process facts this time (they never decide)");
        Census::default()
    });
    let input = input_reading(exe, state, idle_min);
    let lock_line = match lock {
        Some(t) => Some(lock_state(t)?),
        None => None,
    };
    let idle = facts.idle_secs.map(|s| format!("{s:.0} s")).unwrap_or_else(|| "unknown".into());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    println!("[{now}] box-gate: running games {:?}; windowed apps outside the allowlist {:?}; last input {idle} ago (facts, not a veto)", facts.foreign, facts.windows);
    match &input {
        Ok(r) => println!("  input: {}", r.line),
        Err(e) => println!("  input: CHECK FAILED: {e}"),
    }
    if let Some(st) = &lock_line {
        println!("  lock: {st}");
    }
    let (reasons, noted) = decide(&facts, &input, lock_line.as_deref());
    if let Some(n) = noted {
        println!("  {n}");
    }
    Ok(reasons)
}

/// `--wait S --every E`: keep checking every E s (default 300) until FREE (then the FREE-twice
/// confirmation when asked) or the deadline — exit 3 at the deadline with the last reasons.
pub fn cmd(rest: &[String]) -> Result<(), String> {
    let idle_min: f64 = f(rest, "--idle-secs").and_then(|v| v.parse().ok()).unwrap_or(300.0);
    let allow: Vec<String> = f(rest, "--allow").map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
    let twice = rest.iter().any(|a| a == "--twice");
    let wait: u64 = f(rest, "--wait").and_then(|v| v.parse().ok()).unwrap_or(0);
    let every: u64 = f(rest, "--every").and_then(|v| v.parse().ok()).unwrap_or(300);
    let lock = f(rest, "--lock-free");
    let exe = f(rest, "--inputidle").unwrap_or_else(|| INPUTIDLE.to_string());
    let state = f(rest, "--inputidle-state").unwrap_or_else(|| INPUTIDLE_STATE.to_string());
    let t0 = std::time::Instant::now();
    loop {
        let mut reasons = check(&allow, idle_min, lock.as_deref(), &exe, &state)?;
        if reasons.is_empty() && twice {
            println!("second check in 300 s (FREE-twice)…");
            std::thread::sleep(std::time::Duration::from_secs(300));
            reasons = check(&allow, idle_min, lock.as_deref(), &exe, &state)?;
        }
        if reasons.is_empty() {
            println!("box-gate: FREE{}", if twice { " (twice, 5 min apart)" } else { "" });
            return Ok(());
        }
        if t0.elapsed().as_secs() + every > wait {
            eprintln!("box-gate REFUSED: {}", reasons.join("; "));
            std::process::exit(3);
        }
        println!("  not free ({}); next check in {every} s", reasons.join("; "));
        std::thread::sleep(std::time::Duration::from_secs(every));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dec 13, 20:01-22:01 UTC: the box as the sync's 2 h wait saw it at every reading.
    fn parked_minecraft() -> Census {
        Census { foreign: vec!["Minecraft.exe".into(), "javaw.exe".into()], windows: vec![("javaw".into(), "Minecraft 26.4".into()), ("Minecraft".into(), "Minecraft Launcher".into())], idle_secs: Some(7200.0) }
    }

    #[test]
    fn an_idle_box_with_minecraft_parked_reads_free() {
        let input = parse_reading("verdict=free kbm_idle_s=7200 pad_idle_s=unknown pads=0 window_s=300 fg=javaw.exe \"Minecraft 26.4\"", 300.0);
        let (reasons, noted) = decide(&parked_minecraft(), &input, Some("FREE"));
        assert!(reasons.is_empty(), "an idle box is ours whatever is parked on it: {reasons:?}");
        assert!(noted.map(|n| n.contains("Minecraft")).unwrap_or(false), "the parked apps are still noted");
    }

    #[test]
    fn real_input_reads_busy() {
        let input = parse_reading("verdict=busy kbm_idle_s=12 pad_idle_s=unknown pads=0 pointer_moved=true window_changed=false window_s=300 fg=javaw.exe \"Minecraft 26.4\"", 300.0);
        assert!(!decide(&parked_minecraft(), &input, None).0.is_empty());
        assert!(!decide(&Census::default(), &input, None).0.is_empty(), "input is a person on an empty box too");
    }

    #[test]
    fn a_controller_reads_busy() {
        let input = parse_reading("verdict=busy kbm_idle_s=9000 pad_idle_s=4 pads=1 window_s=300 fg=Minecraft.Windows.exe \"Minecraft\"", 300.0);
        assert!(input.as_ref().unwrap().pad_busy);
        assert!(!decide(&Census::default(), &input, None).0.is_empty());
    }

    #[test]
    fn an_app_pumped_clock_reads_free() {
        let input = parse_reading("verdict=free kbm_idle_s=0 clock=app-pumped pad_idle_s=unknown pads=0 window_s=300 fg=MinecraftLauncher.exe \"Minecraft Launcher\"", 300.0);
        assert!(decide(&Census::default(), &input, Some("FREE")).0.is_empty());
    }

    #[test]
    fn a_check_that_cannot_run_reads_busy() {
        assert!(!decide(&Census::default(), &Err("/mnt/c/Users/vjeux/inputidle.exe: No such file or directory".into()), None).0.is_empty());
        let error_line = parse_reading("verdict=error GetLastInputInfo failed", 300.0);
        assert!(error_line.is_err());
        assert!(!decide(&Census::default(), &error_line, None).0.is_empty());
        assert!(parse_reading("", 300.0).is_err());
    }

    #[test]
    fn another_sessions_lock_reads_busy_and_a_dead_one_does_not() {
        let input = parse_reading("verdict=free kbm_idle_s=900 pad_idle_s=unknown pads=0 window_s=300 fg=- \"\"", 300.0);
        assert!(!decide(&Census::default(), &input, Some("HELD by session 080a15b8 (Tiny u10s publish), renewed 12 s ago")).0.is_empty());
        assert!(decide(&Census::default(), &input, Some("DEAD(lease expired 400 s ago)")).0.is_empty());
    }

    #[test]
    fn the_box_lines_of_2026_12_15_parse() {
        let busy = parse_reading("verdict=busy kbm_idle_s=34 pad_idle_s=unknown pads=0 pointer_moved=false window_changed=false idle_max_s=39.1 fg_age_s=? window_s=60 fg=- \"\"\n", 300.0).unwrap();
        assert!(!busy.free && !busy.pad_busy && !busy.moved);
        assert_eq!(busy.kbm_idle_s, Some(34.0));
        assert!(parse_reading("verdict=free kbm_idle_s=106 pad_idle_s=unknown pads=0 window_s=60 fg=- \"\"\n", 60.0).unwrap().free);
    }
}

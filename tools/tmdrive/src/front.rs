//! Taking over an idle box means working ALONGSIDE the person's apps, never on them (the decisions inbox,
//! 2026-12-15, after vjeux's 13:22 PT "We built an entire system so if the box is idle even if minecraft is up,
//! we can take over"): nothing of theirs is closed, killed or typed into, and Minecraft stays open.
//!
//! - KEYS go to the game only: the game's window is brought forward (Alt tap, SetForegroundWindow, then
//!   SwitchToThisWindow, the dance `hold_key` always did) and, if it still is not the foreground window, NO key
//!   is sent: the script exits 3 naming the window that kept the foreground. Before this, the key went to
//!   whatever had the foreground.
//! - A DESKTOP CAPTURE (shotdpi.ps1, gdigrab) is kept only when the game's window had the foreground just before
//!   and just after it. A shot of another app is a failed shot: deleted, retried once, then failed. It is never
//!   committed.
//!
//! Both read the same one-line reading, `front game_pid=… game_hwnd=… fg_pid=… fg_hwnd=… fg_name=… fg_title="…"`,
//! taken on the box itself (every caller runs there).
use std::path::Path;
use std::process::Command;

const POWERSHELL: &str = "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe";

/// Who has the foreground, and the game's window.
#[derive(Debug, Clone, PartialEq)]
pub struct Front {
    pub game_pid: u32,
    pub game_hwnd: i64,
    pub fg_pid: u32,
    pub fg_hwnd: i64,
    pub fg_name: String,
    pub fg_title: String,
}

impl Front {
    /// The game's own window is the foreground window.
    pub fn is_game(&self) -> bool {
        self.game_hwnd != 0 && self.fg_hwnd == self.game_hwnd
    }
    pub fn describe(&self) -> String {
        if self.is_game() {
            format!("Trackmania (pid {}) in front", self.game_pid)
        } else if self.game_hwnd == 0 {
            format!("no Trackmania window; {} \"{}\" in front", self.fg_name, self.fg_title)
        } else {
            format!("{} \"{}\" (pid {}) in front, not Trackmania (pid {})", self.fg_name, self.fg_title, self.fg_pid, self.game_pid)
        }
    }
}

/// The reading line → a [`Front`]. Anything else is an error (an unreadable box is never ours to drive).
pub fn parse_front(out: &str) -> Result<Front, String> {
    let line = out.lines().map(str::trim).find(|l| l.starts_with("front ")).ok_or_else(|| format!("no front reading: {}", out.trim().chars().take(200).collect::<String>()))?;
    let field = |k: &str| line.split_whitespace().find_map(|w| w.strip_prefix(k)).map(|v| v.to_string());
    let num = |k: &str| field(k).and_then(|v| v.parse::<i64>().ok());
    let title = line.split_once("fg_title=").map(|(_, t)| t.trim().trim_matches('"').to_string()).unwrap_or_default();
    Ok(Front {
        game_pid: num("game_pid=").unwrap_or(0) as u32,
        game_hwnd: num("game_hwnd=").unwrap_or(0),
        fg_pid: num("fg_pid=").unwrap_or(0) as u32,
        fg_hwnd: num("fg_hwnd=").ok_or_else(|| format!("front reading without fg_hwnd: {line}"))?,
        fg_name: field("fg_name=").unwrap_or_default(),
        fg_title: title,
    })
}

const SIG: &str = r#"$sig = '[DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, System.UIntPtr dwExtraInfo);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(System.IntPtr hWnd);
[DllImport("user32.dll")] public static extern bool BringWindowToTop(System.IntPtr hWnd);
[DllImport("user32.dll")] public static extern void SwitchToThisWindow(System.IntPtr hWnd, bool fAltTab);
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr hWnd, out uint pid);
[DllImport("user32.dll")] public static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(System.IntPtr hWnd, System.Text.StringBuilder s, int n);
[DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();'
$k = Add-Type -MemberDefinition $sig -Name Front -Namespace TmDriveFront -PassThru
$p = Get-Process Trackmania -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [System.IntPtr]::Zero } | Select-Object -First 1
$h = if ($p) { $p.MainWindowHandle } else { [System.IntPtr]::Zero }
"#;

/// Bring the game's window forward. Nothing happens when it already is. The Alt tap that unlocks
/// SetForegroundWindow is a key event, and it goes to whatever window is in front, so it is used only when that
/// window is the shell, a launcher (`$ours`), or an untitled window (an overlay host such as Overwolf's, which
/// held the foreground on the box on 2026-12-15 — nothing a person reads). Over a person's titled app
/// (Minecraft…) no key is sent: the foreground thread's input is attached for one SetForegroundWindow
/// (AttachThreadInput), then SwitchToThisWindow. If the game still is not in front, the caller refuses.
const BRING: &str = r#"if ($p -and $k::GetForegroundWindow() -ne $h) {
  $f0 = $k::GetForegroundWindow(); $f0p = [uint32]0; $f0t = $k::GetWindowThreadProcessId($f0, [ref]$f0p)
  $f0n = "$((Get-Process -Id $f0p -ErrorAction SilentlyContinue).ProcessName)"
  $sb = New-Object System.Text.StringBuilder 256; [void]$k::GetWindowText($f0, $sb, 256); $f0text = $sb.ToString()
  $ours = @('', 'explorer', 'steam', 'steamwebhelper', 'upc', 'UplayWebCore', 'UbisoftGameLauncher', 'RazerAppEngine', 'powershell', 'conhost', 'WindowsTerminal', 'ShellExperienceHost', 'SearchHost', 'StartMenuExperienceHost', 'LockApp', 'Trackmania')
  if (($ours -contains $f0n) -or ($f0text -eq '')) { $k::keybd_event(0x12, 0x38, 0, [System.UIntPtr]::Zero); [void]$k::SetForegroundWindow($h); $k::keybd_event(0x12, 0x38, 2, [System.UIntPtr]::Zero) }
  else { $me = $k::GetCurrentThreadId(); [void]$k::AttachThreadInput($me, $f0t, $true); [void]$k::BringWindowToTop($h); [void]$k::SetForegroundWindow($h); [void]$k::AttachThreadInput($me, $f0t, $false) }
  Start-Sleep -Milliseconds 200
  if ($k::GetForegroundWindow() -ne $h) { $k::SwitchToThisWindow($h, $true); Start-Sleep -Milliseconds 300 }
}
"#;

const READ: &str = r#"$f = $k::GetForegroundWindow(); $fp = [uint32]0; [void]$k::GetWindowThreadProcessId($f, [ref]$fp)
$fq = Get-Process -Id $fp -ErrorAction SilentlyContinue
$sb2 = New-Object System.Text.StringBuilder 256; [void]$k::GetWindowText($f, $sb2, 256)
$gp = if ($p) { $p.Id } else { 0 }
Write-Output ('front game_pid={0} game_hwnd={1} fg_pid={2} fg_hwnd={3} fg_name={4} fg_title="{5}"' -f $gp, [int64]$h, $fp, [int64]$f, $fq.ProcessName, $sb2.ToString())
"#;

/// The PowerShell that holds one key in the game's window: the focus dance, then the key — or, when the game
/// still is not the foreground window, no key at all (exit 3, the reading names who kept the foreground).
/// `down`/`up` are keybd_event's flags (1/3 for the extended keys: the arrows, Delete).
pub fn key_script(vk: u8, scan: u8, down: u32, up: u32, hold_ms: u64) -> String {
    format!(
        "{SIG}if (-not $p) {{ Write-Output 'no Trackmania process'; exit 1 }}\n{BRING}{READ}if ($k::GetForegroundWindow() -ne $h) {{ Write-Output 'NOT FOCUSED: no key sent'; exit 3 }}\n$k::keybd_event({vk}, {scan}, {down}, [System.UIntPtr]::Zero); Start-Sleep -Milliseconds {hold_ms}; $k::keybd_event({vk}, {scan}, {up}, [System.UIntPtr]::Zero)\nWrite-Output 'held'\n"
    )
}

/// Run a PowerShell script on the box through a file (no quoting layers), the file removed after.
pub fn run_ps(script: &str) -> Result<(i32, String), String> {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let unix = format!("/mnt/c/Users/vjeux/tmdrive-front-{}-{n}.ps1", std::process::id());
    std::fs::write(&unix, script).map_err(|e| format!("{unix}: {e}"))?;
    let win = unix.replace("/mnt/c/", "C:/");
    let out = Command::new(POWERSHELL).args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", &win]).stdin(std::process::Stdio::null()).output();
    let _ = std::fs::remove_file(&unix);
    let out = out.map_err(|e| format!("powershell: {e}"))?;
    Ok((out.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))))
}

/// Read who has the foreground; with `bring`, bring the game's window forward first (nothing else is touched).
pub fn front(bring: bool) -> Result<Front, String> {
    let script = format!("{SIG}{}{READ}", if bring { BRING } else { "" });
    let (_, out) = run_ps(&script)?;
    parse_front(&out)
}

/// The verdict on one desktop capture from the readings taken just before and just after it: kept only when
/// the game's window was the foreground window both times.
pub fn shot_verdict(before: &Result<Front, String>, after: &Result<Front, String>) -> Result<(), String> {
    for (when, r) in [("before", before), ("after", after)] {
        match r {
            Ok(f) if f.is_game() => {}
            Ok(f) => return Err(format!("{when} the capture: {}", f.describe())),
            Err(e) => return Err(format!("{when} the capture: no front reading ({e})")),
        }
    }
    Ok(())
}

/// One desktop capture of the game: bring the game forward, `capture` into `file`, read the front again. A
/// capture of another app (or with no reading) is deleted and taken once more, then failed — never kept.
/// For long captures (gdigrab clips); a still goes through [`shotdpi_guarded`] (one process per shot).
pub fn guarded_capture(file: &Path, capture: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(700));
        }
        let before = front(true);
        if let Ok(b) = &before {
            if !b.is_game() {
                last = format!("not taken: {}", b.describe());
                continue;
            }
        }
        let took = capture();
        let after = front(false);
        match took.and_then(|_| shot_verdict(&before, &after)) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(file);
                last = e;
            }
        }
    }
    Err(format!("{}: a shot of another app is a failed shot — {last}", file.display()))
}

/// The box's DPI-aware desktop capture.
pub const SHOTDPI: &str = "C:\\Users\\vjeux\\shotdpi.ps1";

/// One PowerShell for one still: (the game brought forward,) the front read, shotdpi.ps1, the front read again.
pub fn shot_script(win: &str, bring: bool) -> String {
    format!("{SIG}{}{READ}& '{SHOTDPI}' '{}'\n{READ}", if bring { BRING } else { "" }, win.replace('\'', ""))
}

/// The readings before and after the capture in a [`shot_script`]'s output (the first and the last line).
pub fn readings(out: &str) -> (Result<Front, String>, Result<Front, String>) {
    let lines: Vec<&str> = out.lines().filter(|l| l.trim_start().starts_with("front ")).collect();
    let before = lines.first().map(|l| parse_front(l)).unwrap_or_else(|| Err("no reading before the capture".into()));
    let after = if lines.len() >= 2 { parse_front(lines[lines.len() - 1]) } else { Err("no reading after the capture".into()) };
    (before, after)
}

/// One still of the game into `file` (under /mnt/c): kept only when the game's window was the foreground window
/// just before and just after shotdpi.ps1 ran, else deleted, taken once more, then failed. `bring`: bring the
/// game forward first — false during a drive, whose own key process has just focused the game (an Alt tap would
/// land on the held key).
pub fn shotdpi_guarded(file: &Path, bring: bool) -> Result<(), String> {
    let unix = file.to_str().ok_or("shot path is not utf-8")?;
    let win = unix.strip_prefix("/mnt/c/").map(|r| format!("C:\\{}", r.replace('/', "\\"))).ok_or_else(|| format!("{unix}: a shot goes under /mnt/c"))?;
    let mut last = String::new();
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(700));
        }
        let _ = std::fs::remove_file(file);
        let (code, out) = run_ps(&shot_script(&win, bring))?;
        let (before, after) = readings(&out);
        // PowerShell returns when the file is closed; give the /mnt/c view a moment to show it
        let t0 = std::time::Instant::now();
        while t0.elapsed().as_secs() < 5 && !std::fs::metadata(file).map(|m| m.len() > 0).unwrap_or(false) {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let written = std::fs::metadata(file).map(|m| m.len() > 0).unwrap_or(false);
        let verdict = if code != 0 {
            Err(format!("shotdpi.ps1 exit {code}: {}", out.trim().chars().take(200).collect::<String>()))
        } else if !written {
            Err("not written".into())
        } else {
            shot_verdict(&before, &after)
        };
        match verdict {
            Ok(()) => return Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(file);
                last = e;
            }
        }
    }
    Err(format!("{}: a shot of another app is a failed shot — {last}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(fg_hwnd: i64, fg_name: &str, title: &str) -> Result<Front, String> {
        parse_front(&format!("front game_pid=4242 game_hwnd=1311 fg_pid={} fg_hwnd={fg_hwnd} fg_name={fg_name} fg_title=\"{title}\"\r\n", if fg_hwnd == 1311 { 4242 } else { 777 }))
    }

    #[test]
    fn an_idle_box_with_minecraft_open_captures_trackmania() {
        // Minecraft runs behind (the box-gate let the run in: nobody's input); the game was brought forward
        let tm = reading(1311, "Trackmania", "Trackmania");
        assert!(tm.as_ref().unwrap().is_game());
        assert!(shot_verdict(&tm, &tm).is_ok());
    }

    #[test]
    fn a_wrong_window_capture_fails() {
        let tm = reading(1311, "Trackmania", "Trackmania");
        let mc = reading(5150, "Minecraft.Windows", "Minecraft");
        assert!(!mc.as_ref().unwrap().is_game());
        assert!(shot_verdict(&mc, &mc).is_err(), "Minecraft in front the whole time");
        assert!(shot_verdict(&tm, &mc).is_err(), "Minecraft came forward during the capture");
        assert!(shot_verdict(&mc, &tm).is_err(), "Trackmania was not in front when the shot began");
        assert!(shot_verdict(&Err("powershell: no such file".into()), &tm).is_err(), "no reading is no shot");
        let no_game = parse_front("front game_pid=0 game_hwnd=0 fg_pid=0 fg_hwnd=0 fg_name= fg_title=\"\"").unwrap();
        assert!(!no_game.is_game(), "no game window: hwnd 0 is never the game");
    }

    #[test]
    fn keys_go_to_the_game_or_nowhere() {
        let s = key_script(0x26, 0x48, 1, 3, 3000);
        let guard = s.find("NOT FOCUSED").expect("a focus guard");
        let key_down = s.find("keybd_event(38, 72, 1,").expect("the key itself");
        assert!(guard < key_down, "the guard must run before the key goes down");
        assert!(s[guard..key_down].contains("exit 3"), "a failed focus exits before any key");
        assert!(s.find("SetForegroundWindow($h)").unwrap() < guard, "the game is brought forward first");
        assert!(!s.contains("Stop-Process") && !s.contains("CloseMainWindow") && !s.contains("taskkill"), "nothing of the person's is ever closed");
    }

    #[test]
    fn the_alt_tap_never_lands_on_a_persons_app() {
        // the only key event before the guard is the Alt tap, and it sits behind the shell/launcher/untitled check
        let s = key_script(0x26, 0x48, 1, 3, 3000);
        let ours = s.find("if (($ours -contains $f0n) -or ($f0text -eq ''))").expect("the shell/launcher/untitled check");
        let alt = s.find("keybd_event(0x12").expect("the Alt tap");
        assert!(ours < alt, "the Alt tap only when the shell, a launcher or an untitled window is in front");
        let other = s[ours..].find("else { $me = $k::GetCurrentThreadId(); [void]$k::AttachThreadInput(").expect("over a person's titled app: AttachThreadInput");
        let other_end = s[ours + other..].find('}').unwrap();
        assert!(!s[ours + other..ours + other + other_end].contains("keybd_event"), "over a person's app: no key event at all");
        assert!(s.contains("if ($p -and $k::GetForegroundWindow() -ne $h)"), "nothing at all when the game is already in front");
        assert!(!s[..ours].contains("keybd_event($") && !s[..ours].contains("keybd_event(0x"), "no key event before that check");
    }

    #[test]
    fn the_reading_line_parses() {
        let f = parse_front("noise\nfront game_pid=4242 game_hwnd=1311 fg_pid=777 fg_hwnd=5150 fg_name=javaw fg_title=\"Minecraft 26.4\"\n").unwrap();
        assert_eq!((f.game_pid, f.game_hwnd, f.fg_pid, f.fg_hwnd), (4242, 1311, 777, 5150));
        assert_eq!(f.fg_name, "javaw");
        assert_eq!(f.fg_title, "Minecraft 26.4");
        assert!(parse_front("no Trackmania process").is_err());
    }

    #[test]
    fn a_still_reads_the_front_on_both_sides_of_the_capture() {
        let s = shot_script("C:\\Users\\vjeux\\tinyshots\\x\\shot-0.png", true);
        let shot = s.find("shotdpi.ps1' 'C:\\Users").expect("the capture");
        assert!(s[..shot].contains("front game_pid"), "a reading before");
        assert!(s[shot..].contains("front game_pid"), "a reading after");
        assert!(!shot_script("C:\\x.png", false).contains("SetForegroundWindow($h)"), "no focus change during a drive");
        // Minecraft came forward while the shot was taken: the still is not kept
        let out = "front game_pid=4242 game_hwnd=1311 fg_pid=4242 fg_hwnd=1311 fg_name=Trackmania fg_title=\"Trackmania\"\nfront game_pid=4242 game_hwnd=1311 fg_pid=777 fg_hwnd=5150 fg_name=javaw fg_title=\"Minecraft 26.4\"\n";
        let (b, a) = readings(out);
        assert!(b.as_ref().unwrap().is_game() && !a.as_ref().unwrap().is_game());
        assert!(shot_verdict(&b, &a).is_err());
        let (b, a) = readings("front game_pid=4242 game_hwnd=1311 fg_pid=4242 fg_hwnd=1311 fg_name=Trackmania fg_title=\"Trackmania\"\n");
        assert!(a.is_err() && shot_verdict(&b, &a).is_err(), "no reading after the capture is no shot");
    }
}

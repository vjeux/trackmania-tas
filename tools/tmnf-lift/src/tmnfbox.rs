//! `tmnf-box`: drive TrackMania Nations Forever on the WhiteStick game box
//! through `~/bin/whitestick`: list windows, grab the desktop, focus the
//! TmForever window, send keys, click, type, launch and quit (our own game
//! process only). Windows input goes through a PowerShell file written on the
//! box (user32 keybd_event / mouse_event), the way tmdrive does it for TM2020.
use crate::{die, Args};
use std::io::Write;
use std::process::{Command, Stdio};

const GAME_DIR: &str = "/mnt/c/Users/vjeux/TmNationsForever-a07/app";
const PS: &str = "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe";

fn whitestick(cmd: &str, stdin: Option<&[u8]>, timeout_s: u32) -> Vec<u8> {
    let ws = format!("{}/bin/whitestick", std::env::var("HOME").unwrap_or_default());
    let mut c = Command::new(ws);
    c.arg("--timeout").arg(timeout_s.to_string());
    if stdin.is_none() {
        c.arg("--no-stdin");
    }
    c.arg(cmd).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped());
    let mut child = c.spawn().unwrap_or_else(|e| die(&format!("whitestick: {e}")));
    if let Some(data) = stdin {
        child.stdin.take().unwrap().write_all(data).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    out.stdout
}

/// Run a PowerShell script on the box (written to a file there: no shell quoting of the body).
fn powershell(script: &str) -> String {
    let unix = format!("/mnt/c/Users/vjeux/tmnfbox-{}.ps1", std::process::id());
    let win = unix.replace("/mnt/c/", "C:/");
    whitestick(&format!("cat > {unix}"), Some(script.as_bytes()), 60);
    let out = whitestick(&format!("'{PS}' -NoProfile -ExecutionPolicy Bypass -File '{win}' 2>&1"), None, 120);
    // a call of its own, so the file goes even when the run above hit its timeout
    whitestick(&format!("rm -f '{unix}'"), None, 30);
    String::from_utf8_lossy(&out).into_owned()
}

const USER32: &str = r#"$sig = '[DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, System.UIntPtr dwExtraInfo);
[DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, int dx, int dy, uint dwData, System.UIntPtr dwExtraInfo);
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(System.IntPtr hWnd);
[DllImport("user32.dll")] public static extern void SwitchToThisWindow(System.IntPtr hWnd, bool fAltTab);
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();'
$k = Add-Type -MemberDefinition $sig -Name Keys -Namespace TmnfBox -PassThru
[void]$k::SetProcessDPIAware()
"#;

fn focus_block() -> String {
    r#"$p = Get-Process TmForever -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $p) { Write-Output 'no TmForever process'; exit 1 }
$h = $p.MainWindowHandle
$k::keybd_event(0x12, 0x38, 0, [System.UIntPtr]::Zero); [void]$k::SetForegroundWindow($h); $k::keybd_event(0x12, 0x38, 2, [System.UIntPtr]::Zero); Start-Sleep -Milliseconds 200
if ($k::GetForegroundWindow() -ne $h) { $k::SwitchToThisWindow($h, $true); Start-Sleep -Milliseconds 300 }
Write-Output ("focused " + $p.MainWindowTitle)
"#
    .to_string()
}

pub fn cmd_box(a: &Args) {
    let action = a.req("do");
    match action {
        "windows" => {
            let s = powershell("Get-Process | Where-Object { $_.MainWindowTitle } | Select-Object ProcessName,Id,MainWindowTitle | Format-Table -AutoSize | Out-String -Width 200\n");
            print!("{s}");
        }
        "shot" => {
            let out = a.req("out");
            let w: u32 = a.num("width", 1280);
            let jpg = whitestick(&format!("cd /mnt/c/Users/vjeux && ./ffmpeg.exe -v error -y -f gdigrab -i desktop -frames:v 1 -vf scale={w}:-1 -q:v 3 tmnfbox-shot.jpg >/dev/null 2>&1; cat tmnfbox-shot.jpg"), None, 60);
            std::fs::write(out, &jpg).unwrap();
            println!("{} bytes -> {out}", jpg.len());
        }
        "focus" => print!("{}", powershell(&format!("{USER32}{}", focus_block()))),
        "rects" | "raise" => {
            let raise = action == "raise";
            let script = format!(
                r#"Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public class TmnfWin {{
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [StructLayout(LayoutKind.Sequential)] public struct RECT {{ public int L, T, R, B; }}
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint f);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
}}
'@
[void][TmnfWin]::SetProcessDPIAware()
$ids = @(Get-Process {proc} -ErrorAction SilentlyContinue | ForEach-Object {{ $_.Id }})
$script:found = New-Object System.Collections.ArrayList
[TmnfWin]::EnumWindows([TmnfWin+EnumProc]{{ param($h, $l)
  $p = 0; [void][TmnfWin]::GetWindowThreadProcessId($h, [ref]$p)
  if (($ids -contains $p) -and [TmnfWin]::IsWindowVisible($h)) {{
    $sb = New-Object Text.StringBuilder 256; [void][TmnfWin]::GetWindowText($h, $sb, 256)
    $r = New-Object TmnfWin+RECT; [void][TmnfWin]::GetWindowRect($h, [ref]$r)
    [void]$script:found.Add(("{{0}} '{{1}}' {{2}},{{3}} {{4}}x{{5}}" -f $h, $sb.ToString(), $r.L, $r.T, ($r.R - $r.L), ($r.B - $r.T)))
    if ($true -eq {raise}) {{ if ([TmnfWin]::IsIconic($h)) {{ [void][TmnfWin]::ShowWindow($h, 9) }}; [void][TmnfWin]::SetWindowPos($h, [IntPtr](-1), 0, 0, 0, 0, 0x43) }}
  }}
  return $true }}, [IntPtr]::Zero) | Out-Null
$script:found
"#,
                raise = if raise { "$true" } else { "$false" },
                proc = a.get("proc").unwrap_or("TmForever")
            );
            print!("{}", powershell(&script));
        }
        "key" => {
            let vk = u8::from_str_radix(a.req("vk").trim_start_matches("0x"), 16).unwrap_or_else(|_| die("--vk hex"));
            let hold: u64 = a.num("hold-ms", 60);
            let scan: u8 = match vk {
                0x26 => 0x48,
                0x28 => 0x50,
                0x25 => 0x4B,
                0x27 => 0x4D,
                0x0D => 0x1C,
                0x1B => 0x01,
                0x20 => 0x39,
                0x09 => 0x0F,
                0x2E => 0x53,
                0x08 => 0x0E,
                0xC0 => 0x29,
                _ => 0,
            };
            let ext = if matches!(vk, 0x25..=0x28 | 0x2E) { 1 } else { 0 };
            let focus = if a.has("no-focus") { String::new() } else { focus_block() };
            print!(
                "{}",
                powershell(&format!(
                    "{USER32}{}$k::keybd_event({vk}, {scan}, {ext}, [System.UIntPtr]::Zero); Start-Sleep -Milliseconds {hold}; $k::keybd_event({vk}, {scan}, {}, [System.UIntPtr]::Zero)\nWrite-Output 'key sent'\n",
                    focus,
                    ext | 2
                ))
            );
        }
        "click" => {
            let (x, y): (i32, i32) = (a.num("x", 0), a.num("y", 0));
            let focus = if a.has("no-focus") { String::new() } else { focus_block() };
            print!(
                "{}",
                powershell(&format!("{USER32}{focus}[void]$k::SetCursorPos({x}, {y}); Start-Sleep -Milliseconds 150; $k::mouse_event(2, 0, 0, 0, [System.UIntPtr]::Zero); Start-Sleep -Milliseconds 80; $k::mouse_event(4, 0, 0, 0, [System.UIntPtr]::Zero)\nWrite-Output 'clicked {x},{y}'\n"))
            );
        }
        "type" => {
            let text = a.req("text").replace('\'', "''");
            let focus = if a.has("no-focus") { String::new() } else { focus_block() };
            print!("{}", powershell(&format!("{USER32}{focus}Add-Type -AssemblyName System.Windows.Forms\n[System.Windows.Forms.SendKeys]::SendWait('{text}')\nWrite-Output 'typed'\n")));
        }
        "launch" => {
            let out = whitestick(&format!("cd {GAME_DIR} && (nohup ./TmForever.exe > /home/vjeux/a07tmnf/tmforever.out 2>&1 &) ; sleep 3; /mnt/c/Windows/System32/tasklist.exe /FI \"IMAGENAME eq TmForever.exe\" /NH; true"), None, 60);
            print!("{}", String::from_utf8_lossy(&out));
        }
        "quit" => {
            let out = whitestick("/mnt/c/Windows/System32/taskkill.exe /IM TmForever.exe /F; true", None, 60);
            print!("{}", String::from_utf8_lossy(&out));
        }
        "files" => {
            let out = whitestick("ls -la /mnt/c/Users/vjeux/Documents/TMInterface /mnt/c/Users/vjeux/Documents/TMInterface/Scripts /mnt/c/Users/vjeux/TmNationsForever-a07/UserDir 2>&1; true", None, 60);
            print!("{}", String::from_utf8_lossy(&out));
        }
        "cat" => {
            let out = whitestick(&format!("cat '{}'; true", a.req("path")), None, 60);
            print!("{}", String::from_utf8_lossy(&out));
        }
        _ => die("--do windows|shot|focus|rects|raise|key|click|type|launch|quit|files|cat"),
    }
}

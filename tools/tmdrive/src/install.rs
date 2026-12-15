//! WHICH game install tmdrive drives: resolved, never assumed (2026-12-09).
//!
//! History. On 2026-09-23 the box carried two complete installs (Steam and
//! Ubisoft Connect) whose Openplanet DLLs had drifted apart (1.29.14 and
//! 1.28.0). Whichever launcher a tool called decided which one it got, and the
//! evening went to a 50 s version scan and broken plugins. The Ubisoft copy was
//! removed and `assert_single_install` refused every launch if a second copy
//! ever came back (commit 5b45791e).
//!
//! It came back. On 2026-12-07 19:35–19:41 PT Ubisoft Connect re-created
//! `C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\games\Trackmania`
//! (6.5 GB) while no agent command was running, and every launch on the box
//! stopped. Removing it needs the owner's admin rights, and the first removal
//! did not hold.
//!
//! The intent of that refusal stays: NEVER DRIVE AN INSTALL THAT HAS NOT BEEN
//! RESOLVED. What changes is what gets checked. Not "is there exactly one copy
//! on disk", but "is the game we launch, and the one that ends up running, the
//! install we named":
//!
//! - The target is ONE configured install: the Steam copy that
//!   `steam://rungameid/...` starts ([`crate::ops::GAME_EXE_WIN`]). Set
//!   `TMDRIVE_GAME_EXE` (or pass `tmdrive --game-exe`) to drive another one.
//! - Before a launch, the target's exe must exist and report a file version.
//! - After a launch, the running process's executable must be the target's
//!   ([`check_running`]). A game from another install that WE launched is
//!   killed by its pid and the launch fails. One we did not launch is refused
//!   and left running.
//! - Other installs on disk are reported, not refused.
//!   `TMDRIVE_STRICT_SINGLE_INSTALL=1` (`tmdrive --strict-single-install`)
//!   restores the old refusal.
//!
//! A launch is refused only when the target cannot be resolved.

use crate::{Error, Host, Result};

/// Names the install to drive, in Windows spelling. Unset: the Steam copy.
pub const GAME_EXE_ENV: &str = "TMDRIVE_GAME_EXE";

/// `1` turns any other install on disk back into a refusal (the pre-2026-12-09
/// rule).
pub const STRICT_ENV: &str = "TMDRIVE_STRICT_SINGLE_INSTALL";

/// Where other copies of the game have appeared on this box. Reported when
/// present, never driven.
pub const OTHER_INSTALL_DIRS_WIN: &[&str] =
    &["C:\\Program Files (x86)\\Ubisoft\\Ubisoft Game Launcher\\games\\Trackmania"];

/// The install a launch drives, as resolved from the box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    /// Windows spelling: what Steam, Explorer and the process table use.
    pub exe_win: String,
    /// The same file as WSL sees it.
    pub exe_unix: String,
    /// The exe's file version, as Windows reports it.
    pub version: String,
    /// Other Trackmania installs present on disk: reported, not driven.
    pub others: Vec<String>,
}

impl Install {
    pub fn summary(&self) -> String {
        let mut s = format!("{} (version {})", self.exe_win, self.version);
        if !self.others.is_empty() {
            s.push_str(&format!(
                "; another install is on disk and is NOT driven: {}",
                self.others.join(", ")
            ));
        }
        s
    }
}

/// The install to drive: `TMDRIVE_GAME_EXE` when set, else the Steam copy.
pub fn target_exe_win() -> String {
    target_from(std::env::var(GAME_EXE_ENV).ok())
}

fn target_from(env: Option<String>) -> String {
    match env.map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
        Some(v) => v,
        None => crate::ops::GAME_EXE_WIN.to_string(),
    }
}

/// Is the old one-copy-only refusal switched back on?
pub fn strict() -> bool {
    strict_from(std::env::var(STRICT_ENV).ok())
}

fn strict_from(env: Option<String>) -> bool {
    env.map(|v| {
        let v = v.trim();
        v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
    })
    .unwrap_or(false)
}

/// `C:\a\b` or `C:/a/b` to `/mnt/c/a/b`. A WSL path passes through unchanged.
pub fn win_to_unix(p: &str) -> Option<String> {
    let p = p.trim();
    if p.starts_with("/mnt/") {
        return Some(p.to_string());
    }
    let b = p.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        let drive = (b[0] as char).to_ascii_lowercase();
        return Some(format!("/mnt/{drive}/{}", p[3..].replace('\\', "/")));
    }
    None
}

/// One spelling to compare executable paths in: drive-letter form, forward
/// slashes, lower case (Windows paths are case-insensitive).
pub fn normalize_exe(p: &str) -> String {
    let p = p.trim().trim_matches('"');
    let s = match p.strip_prefix("/mnt/") {
        Some(rest) => {
            let mut it = rest.splitn(2, '/');
            let drive = it.next().unwrap_or("");
            let tail = it.next().unwrap_or("");
            format!("{drive}:/{tail}")
        }
        None => p.replace('\\', "/"),
    };
    s.to_lowercase()
}

pub fn same_exe(a: &str, b: &str) -> bool {
    normalize_exe(a) == normalize_exe(b)
}

/// Decide, from what the box answered, which install to drive.
///
/// Pure, so the one-install and two-install cases are tested without a box.
/// Refuses only when the target cannot be resolved, or when the strict flag
/// asks for the old one-copy rule.
pub fn choose_install(
    target_win: &str,
    target_exists: bool,
    version: Option<&str>,
    others_present: &[String],
    strict: bool,
) -> Result<Install> {
    let exe_unix = win_to_unix(target_win).ok_or_else(|| {
        Error::Op(format!(
            "{target_win}: not a Windows path to a game executable; set {GAME_EXE_ENV} to one, e.g. {}",
            crate::ops::GAME_EXE_WIN
        ))
    })?;
    let others: Vec<String> =
        others_present.iter().filter(|o| !same_exe(o, target_win)).cloned().collect();
    if !target_exists {
        let hint = if others.is_empty() {
            String::new()
        } else {
            format!(
                " Another install exists ({}), but tmdrive does not drive an install it was not \
                 told to drive: point {GAME_EXE_ENV} (or --game-exe) at it to use it.",
                others.join(", ")
            )
        };
        return Err(Error::Op(format!(
            "the game install to drive is not there: {target_win} does not exist.{hint}"
        )));
    }
    let version = version.map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| {
        Error::Op(format!(
            "{target_win} exists but reports no file version, so it is not an executable tmdrive \
             can vouch for; refusing to launch it"
        ))
    })?;
    if strict && !others.is_empty() {
        return Err(Error::Op(format!(
            "TWO GAME INSTALLS ({STRICT_ENV}=1 / --strict-single-install). Another Trackmania \
             lives at:\n  {}\nWithout the strict flag tmdrive drives the configured install \
             ({target_win}) and checks that the running game is that install's.",
            others.join("\n  ")
        )));
    }
    Ok(Install { exe_win: target_win.to_string(), exe_unix, version: version.to_string(), others })
}

/// Every place a copy may be, in Windows spelling: the default target first.
fn candidate_exes() -> Vec<String> {
    let mut v = vec![crate::ops::GAME_EXE_WIN.to_string()];
    for d in OTHER_INSTALL_DIRS_WIN {
        v.push(format!("{d}\\Trackmania.exe"));
    }
    v
}

/// Resolve the install a launch drives. Read-only.
///
/// A box that cannot be asked is an error, never "not installed": an absent
/// answer must not read as a negative one.
pub fn resolve_install(host: &Host) -> Result<Install> {
    let target = target_exe_win();
    let exists = match win_to_unix(&target) {
        Some(u) => file_exists(host, &u)?,
        None => false,
    };
    let version = if exists { file_version(host, &target)? } else { None };
    let mut others = Vec::new();
    for c in candidate_exes() {
        if same_exe(&c, &target) {
            continue;
        }
        if let Some(u) = win_to_unix(&c) {
            if file_exists(host, &u)? {
                others.push(c);
            }
        }
    }
    choose_install(&target, exists, version.as_deref(), &others, strict())
}

fn file_exists(host: &Host, unix: &str) -> Result<bool> {
    let out = host
        .read_cmd(&format!("test -f '{}' && echo yes || echo no", unix.replace('\'', "")))
        .map_err(|e| Error::Op(format!("cannot check {unix}: {e}")))?;
    match out.trim() {
        "yes" => Ok(true),
        "no" => Ok(false),
        other => Err(Error::Op(format!("cannot check {unix}: unexpected answer `{other}`"))),
    }
}

/// The exe's FileVersion, read by Windows itself.
fn file_version(host: &Host, exe_win: &str) -> Result<Option<String>> {
    let ps = crate::system32("WindowsPowerShell/v1.0/powershell.exe");
    let out = host
        .read_cmd(&format!(
            "'{ps}' -NoProfile -NonInteractive -Command \"(Get-Item -LiteralPath '{}').VersionInfo.FileVersion\" 2>/dev/null",
            exe_win.replace('\'', "''")
        ))
        .map_err(|e| Error::Op(format!("cannot read the version of {exe_win}: {e}")))?;
    let v = out.trim().to_string();
    Ok(if v.is_empty() { None } else { Some(v) })
}

/// A running process's executable path, from the process table
/// (Win32_Process.ExecutablePath). `None` means it could not be read, which is
/// NOT the same as "another install".
pub fn process_exe(host: &Host, pid: u32) -> Option<String> {
    let ps = crate::system32("WindowsPowerShell/v1.0/powershell.exe");
    let out = host
        .read_cmd(&format!(
            "'{ps}' -NoProfile -NonInteractive -Command \"(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').ExecutablePath\" 2>/dev/null"
        ))
        .ok()?;
    let p = out.trim().to_string();
    if p.is_empty() {
        None
    } else {
        Some(p)
    }
}

/// What the running game turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Running {
    /// The resolved install's executable.
    Ours,
    /// Another executable (its path).
    Other(String),
    /// The path could not be read: no signal, not a verdict.
    Unknown,
}

pub fn check_running(install: &Install, exe: Option<&str>) -> Running {
    match exe.map(str::trim).filter(|e| !e.is_empty()) {
        None => Running::Unknown,
        Some(e) if same_exe(e, &install.exe_win) => Running::Ours,
        Some(e) => Running::Other(e.to_string()),
    }
}

/// What a launch does with a game process it started, once that process's
/// executable has been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    /// It runs from the resolved install.
    Ours,
    /// It exited before it could be checked: the start-up HAND-OFF, not a
    /// verdict. The process Steam starts registers with Ubisoft Connect and
    /// exits, and the launcher starts the real game, up to minutes later on a
    /// cold launcher chain. Wait for the game it hands off to, and check that.
    HandedOff,
    /// Stop the launch and kill this pid, which the launch started: another
    /// install's game, or a LIVE process whose executable cannot be read.
    Kill(String),
}

/// Decide what to do with a started process. Pure: `alive` is asked only when
/// the executable could not be read, and `None` there (no answer from the
/// process table) is not "gone".
///
/// 2026-12-15: the first version read every unreadable path as "cannot vouch
/// for it" and killed. After the game update, the settled pid was the
/// short-lived bootstrapper; it had exited by the time its path was read, the
/// launch killed a pid that no longer existed and failed, and the Ubisoft
/// launcher brought the real game up two minutes later with no lock bound.
pub fn started_verdict(install: &Install, running: &Running, alive: Option<bool>) -> Started {
    match running {
        Running::Ours => Started::Ours,
        Running::Other(p) => Started::Kill(format!(
            "the launch started the WRONG install: it runs {p}, not {}",
            install.exe_win
        )),
        Running::Unknown => match alive {
            Some(false) => Started::HandedOff,
            _ => Started::Kill(format!(
                "it is running but its executable cannot be read, so it cannot be checked against {}",
                install.exe_win
            )),
        },
    }
}

/// Is `pid` still a running Trackmania? `None` when the process table gave no
/// answer at all (WSL interop down): no signal, which must not read as "gone".
pub fn pid_alive(host: &Host, pid: u32) -> Option<bool> {
    let out = host
        .read_cmd(&format!(
            "{} /FI \"PID eq {pid}\" /NH /FO CSV 2>/dev/null",
            crate::system32("tasklist.exe")
        ))
        .ok()?;
    pid_alive_from(&out)
}

fn pid_alive_from(tasklist_out: &str) -> Option<bool> {
    if tasklist_out.lines().any(|l| l.contains("Trackmania.exe")) {
        Some(true)
    } else if tasklist_out.contains("INFO:") {
        // "INFO: No tasks are running which match the specified criteria."
        Some(false)
    } else {
        None
    }
}

/// Read the running game's executable, a few times before calling it unknown:
/// a process in the middle of its startup hand-off can briefly answer nothing.
pub fn running_check(host: &Host, install: &Install, pid: u32) -> Running {
    for i in 0..3 {
        let r = check_running(install, process_exe(host, pid).as_deref());
        if r != Running::Unknown {
            return r;
        }
        if i < 2 {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
    Running::Unknown
}

/// A running game this caller did NOT start: refused when it is from another
/// install, and never killed. An unreadable path is reported and allowed: the
/// game was already up, and nothing here launched it.
pub fn check_adopted(host: &Host) -> Result<()> {
    let install = resolve_install(host)?;
    let Some(pid) = crate::game_pid(host) else { return Ok(()) };
    match running_check(host, &install, pid) {
        Running::Ours => Ok(()),
        Running::Other(p) => Err(Error::Op(format!(
            "the running Trackmania (pid {pid}) is from another install: {p}. tmdrive drives {} \
             and refuses to drive this one; it did not start it, so it leaves it running.",
            install.exe_win
        ))),
        Running::Unknown => {
            eprintln!(
                "tmdrive: cannot read the running game's executable (pid {pid}); using it unverified"
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEAM: &str = "C:\\Program Files (x86)\\Steam\\steamapps\\common\\Trackmania\\Trackmania.exe";
    const UBI: &str =
        "C:\\Program Files (x86)\\Ubisoft\\Ubisoft Game Launcher\\games\\Trackmania\\Trackmania.exe";

    #[test]
    fn one_install_resolves() {
        let i = choose_install(STEAM, true, Some("2026.2.2.1751"), &[], false).unwrap();
        assert_eq!(i.exe_win, STEAM);
        assert_eq!(i.exe_unix, "/mnt/c/Program Files (x86)/Steam/steamapps/common/Trackmania/Trackmania.exe");
        assert_eq!(i.version, "2026.2.2.1751");
        assert!(i.others.is_empty());
    }

    #[test]
    fn two_installs_resolve_to_the_target_and_report_the_other() {
        let i = choose_install(STEAM, true, Some("2026.2.2.1751"), &[UBI.to_string()], false).unwrap();
        assert_eq!(i.exe_win, STEAM);
        assert_eq!(i.others, vec![UBI.to_string()]);
        assert!(i.summary().contains("NOT driven"));
    }

    #[test]
    fn two_installs_refused_under_the_strict_flag() {
        let e = choose_install(STEAM, true, Some("2026.2.2.1751"), &[UBI.to_string()], true).unwrap_err();
        assert!(e.to_string().contains("TWO GAME INSTALLS"), "{e}");
    }

    #[test]
    fn strict_with_one_install_still_resolves() {
        assert!(choose_install(STEAM, true, Some("1.0"), &[], true).is_ok());
    }

    #[test]
    fn a_missing_target_is_refused_even_when_another_install_exists() {
        let e = choose_install(STEAM, false, None, &[UBI.to_string()], false).unwrap_err();
        let m = e.to_string();
        assert!(m.contains("does not exist"), "{m}");
        assert!(m.contains(UBI), "the message names the other install: {m}");
        assert!(m.contains(GAME_EXE_ENV), "the message says how to choose it: {m}");
    }

    #[test]
    fn a_target_without_a_version_is_refused() {
        assert!(choose_install(STEAM, true, None, &[], false).is_err());
        assert!(choose_install(STEAM, true, Some("  "), &[], false).is_err());
    }

    #[test]
    fn a_target_that_is_not_a_windows_path_is_refused() {
        assert!(choose_install("Trackmania.exe", true, Some("1.0"), &[], false).is_err());
    }

    #[test]
    fn the_other_install_can_be_chosen_explicitly() {
        // TMDRIVE_GAME_EXE pointed at the Ubisoft copy: the Steam copy becomes the "other".
        let i = choose_install(UBI, true, Some("2026.2.2.1751"), &[STEAM.to_string(), UBI.to_string()], false)
            .unwrap();
        assert_eq!(i.exe_win, UBI);
        assert_eq!(i.others, vec![STEAM.to_string()]);
    }

    #[test]
    fn the_target_defaults_to_the_steam_copy() {
        assert_eq!(target_from(None), crate::ops::GAME_EXE_WIN);
        assert_eq!(target_from(Some("   ".into())), crate::ops::GAME_EXE_WIN);
        assert_eq!(target_from(Some(format!(" {UBI} "))), UBI);
    }

    #[test]
    fn the_strict_flag_reads_its_spellings() {
        assert!(!strict_from(None));
        assert!(!strict_from(Some("0".into())));
        assert!(strict_from(Some("1".into())));
        assert!(strict_from(Some("TRUE".into())));
    }

    #[test]
    fn paths_convert_and_compare_across_spellings() {
        assert_eq!(win_to_unix("C:/Users/vjeux/x.exe").as_deref(), Some("/mnt/c/Users/vjeux/x.exe"));
        assert_eq!(win_to_unix("D:\\a\\b").as_deref(), Some("/mnt/d/a/b"));
        assert_eq!(win_to_unix("/mnt/c/a").as_deref(), Some("/mnt/c/a"));
        assert_eq!(win_to_unix("relative\\x.exe"), None);
        assert!(same_exe(STEAM, "c:/program files (x86)/steam/steamapps/common/trackmania/trackmania.exe"));
        assert!(same_exe(STEAM, "/mnt/c/Program Files (x86)/Steam/steamapps/common/Trackmania/Trackmania.exe"));
        assert!(!same_exe(STEAM, UBI));
    }

    #[test]
    fn the_running_game_is_checked_against_the_resolved_install() {
        let i = choose_install(STEAM, true, Some("1.0"), &[UBI.to_string()], false).unwrap();
        assert_eq!(check_running(&i, Some(&STEAM.to_uppercase())), Running::Ours);
        assert_eq!(check_running(&i, Some(UBI)), Running::Other(UBI.to_string()));
        assert_eq!(check_running(&i, None), Running::Unknown);
        assert_eq!(check_running(&i, Some("  ")), Running::Unknown);
    }

    #[test]
    fn a_started_game_from_the_resolved_install_is_kept() {
        let i = choose_install(STEAM, true, Some("1.0"), &[UBI.to_string()], false).unwrap();
        assert_eq!(started_verdict(&i, &Running::Ours, Some(true)), Started::Ours);
    }

    #[test]
    fn a_started_game_from_another_install_is_killed() {
        let i = choose_install(STEAM, true, Some("1.0"), &[UBI.to_string()], false).unwrap();
        match started_verdict(&i, &Running::Other(UBI.to_string()), Some(true)) {
            Started::Kill(why) => assert!(why.contains("WRONG install"), "{why}"),
            v => panic!("expected Kill, got {v:?}"),
        }
    }

    #[test]
    fn a_started_pid_that_already_exited_is_the_hand_off_not_a_kill() {
        // 2026-12-15: the bootstrapper had exited by the time its path was read.
        let i = choose_install(STEAM, true, Some("1.0"), &[UBI.to_string()], false).unwrap();
        assert_eq!(started_verdict(&i, &Running::Unknown, Some(false)), Started::HandedOff);
    }

    #[test]
    fn a_live_started_pid_with_an_unreadable_path_is_still_killed() {
        let i = choose_install(STEAM, true, Some("1.0"), &[], false).unwrap();
        assert!(matches!(started_verdict(&i, &Running::Unknown, Some(true)), Started::Kill(_)));
        // No answer from the process table is not "gone".
        assert!(matches!(started_verdict(&i, &Running::Unknown, None), Started::Kill(_)));
    }

    #[test]
    fn the_process_table_answers_are_read_three_ways() {
        assert_eq!(pid_alive_from("\"Trackmania.exe\",\"64868\",\"Console\",\"1\",\"512,000 K\"\r\n"), Some(true));
        assert_eq!(
            pid_alive_from("INFO: No tasks are running which match the specified criteria.\r\n"),
            Some(false)
        );
        assert_eq!(pid_alive_from(""), None);
    }
}

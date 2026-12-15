//! Every operation that CHANGES the game's state.
//!
//! All of them take `&GameLock`. That is the enforcement on the Rust side:
//! there is no way to spell one of these calls without first holding the box,
//! so "I forgot to lock" is a compile error rather than a corrupted run found
//! days later. The contract test `no_raw_game_access.rs` asserts this file
//! contains nothing but guarded operations.
//!
//! Read-only helpers live in the crate root, not here.

use crate::{drive_c, system32, Error, GameLock, Result};

/// The ONE Trackmania install, in the Windows spelling Explorer needs.
///
/// WHY THERE IS EXACTLY ONE, AND WHY IT IS THIS ONE.
///
/// This box used to carry two complete installs -- Steam (7.0 GB) and Ubisoft
/// (6.5 GB) -- same game executable, INDEPENDENT Openplanet DLLs beside them.
/// Whichever launcher a tool happened to call decided which Openplanet it got,
/// and the two drifted: 1.29.14 on one, 1.28.0 on the other. That cost an
/// evening on 2026-09-23 -- a 50 s `Autodetecting game version data` scan on
/// every start and every plugin broken by APIs 1.28.0 lacks -- and it
/// presented as a network problem, then a hard link, then a crash. It was none
/// of those.
///
/// Steam is the survivor because Steam MANAGES it (`StateFlags 4`,
/// `BytesToDownload 0`: installed, current, silent). The Ubisoft copy was
/// unmanaged and sat behind an "Update available" modal that blocked launches.
///
/// 2026-12-09: the Ubisoft copy came back on its own (2026-12-07), so this is
/// now the DEFAULT target of install resolution rather than a claim that no
/// other copy exists: [`crate::install`] checks this exe before a launch and
/// the running game's exe after it. `TMDRIVE_GAME_EXE` names another target.
pub const GAME_EXE_WIN: &str =
    "C:\\Program Files (x86)\\Steam\\steamapps\\common\\Trackmania\\Trackmania.exe";

/// Steam's own app id for Trackmania.
///
/// LAUNCH THROUGH STEAM, NOT THROUGH THE EXE. Running `Trackmania.exe`
/// directly -- even the right one -- leaves Ubisoft Connect to sort out
/// entitlement on its own, and it does so by showing a modal that silently
/// prevents the game from starting. `steam://rungameid/...` hands the whole
/// launcher dance to Steam, which owns the licence here: measured
/// 2026-09-23, game up in 18 s and Openplanet 12 s later, against a launch
/// that simply never produced a process.
pub const STEAM_APP_ID: &str = "2225070";

/// The game directory, as a WSL-visible path.
pub const GAME_DIR_UNIX: &str = "/mnt/c/Program Files (x86)/Steam/steamapps/common/Trackmania";

/// Every process name the game runs under.
pub const GAME_IMAGES: &[&str] = &["Trackmania.exe", "TmForever.exe"];

/// Also killed when restarting: the launcher re-spawns the game, so leaving it
/// running defeats the restart.
pub const GAME_AND_LAUNCHER_IMAGES: &[&str] =
    &["Trackmania.exe", "UbisoftGameLauncher.exe", "upc.exe"];

/// Openplanet's log, which is the only honest account of whether a launch
/// actually finished starting.
pub const OP_LOG: &str = "/mnt/c/Users/vjeux/OpenplanetNext/Openplanet.log";

/// What the newest Openplanet session says about the game `pid`.
#[derive(Debug, Clone, PartialEq)]
enum OpState {
    /// `Loop entry initialization...`: the script engine is coming up.
    Ready,
    /// This game's session, not at the loop yet: still starting, or stalled on
    /// the Nadeo web-services login (see [`openplanet_ready`]).
    Stalled,
    /// This game's Openplanet gave up: a game build newer than Openplanet
    /// (2026-12-15 14:16 PT: the game updated to 2026.12.1, and Openplanet
    /// 1.29.14 logged `Unknown game version … Openplanet can not initialize`).
    Unsupported(String),
    /// No session of THIS game in the log: Openplanet has not started in it
    /// (yet), or never will. The newest session is an older game's; reading it
    /// as this game's called a dead 14:05 session ready after the 14:16 update.
    NoSession,
}

/// The newest session of `log` (the text from its last `Openplanet for
/// Trackmania` line) read against the game `pid` (its `Process ID:` line).
fn op_state(log: &str, pid: u32) -> OpState {
    let Some(start) = log.rfind("Openplanet for Trackmania") else {
        return OpState::NoSession;
    };
    let session = &log[start..];
    let session_pid = session.lines().find_map(|l| l.split("Process ID:").nth(1)).and_then(|v| v.trim().parse::<u32>().ok());
    if session_pid != Some(pid) {
        return OpState::NoSession;
    }
    if session.contains("Loop entry initialization") {
        return OpState::Ready;
    }
    if let Some(l) = session.lines().find(|l| l.contains("can not initialize") || l.contains("Unknown game version")) {
        return OpState::Unsupported(l.split("]  ").last().unwrap_or(l).trim().to_string());
    }
    OpState::Stalled
}

/// Did the newest Openplanet session — the game `pid`'s own — finish starting?
///
/// `Loop entry initialization...` is the line that means the script engine is
/// coming up. A session that sits at `Initializing meta...` is stalled on the
/// Nadeo web-services login — Openplanet is in the process and healthy, the
/// game renders, and then the game exits on its own a few minutes later with
/// no crash and no Windows error record. shootctl learned this in August; it
/// cost this session another two hours to rediscover from the other end.
fn openplanet_ready(host: &crate::Host, pid: u32) -> OpState {
    let out = host
        .read_cmd(&format!(
            "n=$(grep -n 'Openplanet for Trackmania' '{OP_LOG}' 2>/dev/null | tail -1 | cut -d: -f1); \
             [ -n \"$n\" ] && tail -n +\"$n\" '{OP_LOG}' | head -600; true"
        ))
        .unwrap_or_default();
    op_state(&out, pid)
}

/// Launch the game and wait until it is actually usable.
///
/// Three things have to be true, and each has burned an evening when assumed:
/// the process exists, it is the one that survives the startup handoff, and
/// Openplanet finished starting rather than stalling on the Nadeo login.
/// A stalled login is RETRIED, because the game it produces dies minutes later
/// for no visible reason.
/// The longest one launch attempt waits, in seconds (2026-12-15); the
/// environment variable [`LAUNCH_ATTEMPT_ENV`] overrides it.
///
/// A cold start on the render box measured about 4.5 min: Steam's
/// RunningInstallScript waits ~2m20s on a UAC prompt nobody answers, the
/// process Steam starts then hands off to the real game about two minutes
/// later, then Openplanet starts. The old 240 s attempt ended inside the
/// hand-off, and its retry killed the chain and started the install-script
/// wait again: three attempts, no game.
pub const LAUNCH_ATTEMPT_S: u64 = 480;

/// Overrides [`LAUNCH_ATTEMPT_S`] (whole seconds, at least 30).
pub const LAUNCH_ATTEMPT_ENV: &str = "TMDRIVE_LAUNCH_ATTEMPT_S";

fn attempt_cap_s() -> u64 {
    attempt_cap_from(std::env::var(LAUNCH_ATTEMPT_ENV).ok())
}

fn attempt_cap_from(env: Option<String>) -> u64 {
    env.and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&s| s >= 30)
        .unwrap_or(LAUNCH_ATTEMPT_S)
}

/// What a launch attempt does first.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Ask Steam for the game.
    Launch,
    /// Part of the previous attempt's chain is still alive (the game, or the
    /// Ubisoft launcher about to bring it up): wait on it. Never kill it, and
    /// never launch over it.
    WaitOnChain,
}

fn next_step(attempt: u32, chain_alive: Option<bool>) -> Step {
    match (attempt, chain_alive) {
        (1, _) => Step::Launch,
        (_, Some(false)) => Step::Launch,
        // Alive, or no answer from the process table: launching again over a
        // chain that may still be delivering is what failed on 2026-12-15.
        _ => Step::WaitOnChain,
    }
}

/// The three-equal-looks settle as a state machine. One failed read of the
/// process table is tolerated (it neither counts nor resets); a second in a
/// row resets, as a look with no game does.
#[derive(Default)]
struct Settler {
    pid: Option<u32>,
    hits: u32,
    failed: u32,
}

impl Settler {
    fn observe(&mut self, read: Option<Option<u32>>) -> Option<u32> {
        match read {
            None => {
                self.failed += 1;
                if self.failed >= 2 {
                    self.pid = None;
                    self.hits = 0;
                }
                return None;
            }
            Some(look) => {
                self.failed = 0;
                match look {
                    Some(p) if Some(p) == self.pid => self.hits += 1,
                    Some(p) => {
                        self.pid = Some(p);
                        self.hits = 1;
                    }
                    None => {
                        self.pid = None;
                        self.hits = 0;
                    }
                }
            }
        }
        if self.hits >= 3 {
            self.pid
        } else {
            None
        }
    }
}

pub fn launch(lock: &GameLock, timeout_s: u64) -> Result<u32> {
    let install = crate::install::resolve_install(&lock.host)?;
    eprintln!("tmdrive: driving {}", install.summary());
    let per_attempt = timeout_s.min(attempt_cap_s());

    if let Some(pid) = crate::game_pid(&lock.host) {
        // A game this call did not start: it must be the resolved install's,
        // and it is never killed for being another's.
        match crate::install::running_check(&lock.host, &install, pid) {
            crate::install::Running::Other(p) => {
                return Err(Error::Op(format!(
                    "a Trackmania from another install is running (pid {pid}, {p}). tmdrive \
                     drives {} and will neither adopt nor kill a game it did not start.",
                    install.exe_win
                )))
            }
            crate::install::Running::Unknown => eprintln!(
                "tmdrive: cannot read the running game's executable (pid {pid}); adopting it unverified"
            ),
            crate::install::Running::Ours => {}
        }
        match openplanet_ready(&lock.host, pid) {
            OpState::Ready => {
                lock.bind_game(pid)?;
                return Ok(pid);
            }
            OpState::Unsupported(line) => {
                return Err(Error::Op(format!(
                    "the running game (pid {pid}) has no working Openplanet: {line}. Openplanet needs \
                     its release for this game build (openplanet.dev); not adopted, not killed."
                )))
            }
            OpState::NoSession => {
                return Err(Error::Op(format!(
                    "the running game (pid {pid}) has no Openplanet session of its own in {OP_LOG} \
                     (Openplanet did not load in it); not adopted, not killed."
                )))
            }
            OpState::Stalled => {}
        }
        // Stalled at the Nadeo login, and not started by this launch: such a
        // game exits on its own within minutes. It is waited out, never killed
        // (2026-12-15: nothing is killed while the chain lives).
        eprintln!(
            "tmdrive: the running game (pid {pid}) is stalled in Openplanet startup and this launch \
             did not start it: waiting up to {per_attempt}s for it to exit on its own (not killed)"
        );
        if !wait_chain_gone(lock, per_attempt) {
            return Err(Error::Op(format!(
                "the stalled game (pid {pid}) or its launcher is still running after {per_attempt}s. \
                 This launch did not start it, so it was not killed; launch again once it is gone."
            )));
        }
    }

    let mut last = String::new();
    for attempt in 1..=3u32 {
        // RETRY ONLY ONCE THE WHOLE CHAIN IS GONE (2026-12-15). A failed attempt
        // used to kill the game and launcher by name and ask Steam again; on a
        // cold box that killed a chain two minutes from delivering the game and
        // restarted Steam's 2-minute install-script wait, three times over.
        match next_step(attempt, crate::launch_chain_alive(&lock.host)) {
            Step::Launch => {
                lock.host
                    .read_cmd(&format!(
                        "{}/Windows/explorer.exe 'steam://rungameid/{STEAM_APP_ID}' >/dev/null 2>&1 || true",
                        drive_c()
                    ))
                    .map_err(Error::Op)?;
            }
            Step::WaitOnChain => eprintln!(
                "tmdrive: attempt {attempt}: the launch chain (Trackmania or the Ubisoft launcher) is still \
                 alive; waiting on it instead of killing it or launching over it"
            ),
        }

        match launch_settle(lock, &install, per_attempt, attempt) {
            Ok(pid) => return Ok(pid),
            // The wrong install came up: relaunching would start it again.
            Err(Settle::Fatal(e)) => return Err(e),
            Err(Settle::Retry(e)) => {
                last = e;
                eprintln!("tmdrive: launch attempt {attempt} failed: {last}");
            }
        }
    }
    let left = match crate::launch_chain_alive(&lock.host) {
        Some(true) => " The launch chain is still alive and was left running; nothing was killed.",
        _ => "",
    };
    Err(Error::Op(format!(
        "the game would not start in 3 attempts of up to {per_attempt}s: {last}.{left}"
    )))
}

/// How a launch attempt ended, when it did not end with a usable game.
enum Settle {
    /// Worth another attempt (no process, a stalled Openplanet login). The next
    /// attempt waits on a chain that is still alive, or launches again once it
    /// is gone.
    Retry(String),
    /// Not worth one: the game that came up is not the resolved install's.
    Fatal(Error),
}

/// Wait for the whole launch chain to be gone; `false` when it is still alive
/// (or unreadable) at the deadline.
fn wait_chain_gone(lock: &GameLock, secs: u64) -> bool {
    let deadline = crate::now_s() + secs;
    loop {
        if crate::launch_chain_alive(&lock.host) == Some(false) {
            return true;
        }
        if crate::now_s() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
        lock.renew();
    }
}

/// Wait for a stable pid, check it is the resolved install's, then wait for
/// Openplanet to finish starting.
fn launch_settle(
    lock: &GameLock,
    install: &crate::install::Install,
    timeout_s: u64,
    attempt: u32,
) -> std::result::Result<u32, Settle> {
    let deadline = crate::now_s() + timeout_s;
    let mut settler = Settler::default();
    let pid = loop {
        // Not the first pid we see: Trackmania hands off during startup (the
        // process Steam starts registers with Ubisoft Connect and exits, and
        // the launcher spawns the real game). Binding the first pid bound the
        // bootstrapper, and seconds later the lock believed its game had died.
        // One failed read of the process table does not reset the count.
        if let Some(p) = settler.observe(crate::game_pid_read(&lock.host)) {
            break p;
        }
        if crate::now_s() >= deadline {
            return Err(Settle::Retry(format!("no game process settled within {timeout_s}s")));
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
        lock.renew();
    };

    // THE GAME THAT CAME UP MUST BE THE INSTALL WE NAMED (2026-12-09). This
    // launch started it, so a wrong one is ours to stop — by its pid, nothing
    // else. A settled pid that is already gone when its path is read is the
    // bootstrapper's hand-off (2026-12-15), not a verdict: the loop below
    // checks the game it hands off to.
    let mut verified = verify_started(lock, install, pid).map_err(Settle::Fatal)?;
    if !verified {
        eprintln!(
            "tmdrive: pid {pid} exited before it could be checked (the start-up hand-off); \
             waiting for the game it hands off to"
        );
    }

    // The process exists. Now: did Openplanet finish starting, or is it stuck
    // on the Nadeo login? A stalled one renders fine and then exits minutes
    // later, so waiting this out here is far cheaper than debugging it later.
    // The session read is the CURRENT game's: the settled pid can be the
    // bootstrapper, which exits when the Ubisoft launcher brings up the real
    // game about two minutes later (2026-12-15: pid 64868 settled, the real
    // game was 34504). That hand-off is waited out, not a failure.
    let mut last = OpState::NoSession;
    let mut game = pid;
    while crate::now_s() < deadline {
        if let Some(cur) = crate::game_pid(&lock.host) {
            // A pid that vanishes under its own check is another hand-off step:
            // the next tick reads the game after it.
            if cur != game && verify_started(lock, install, cur).map_err(Settle::Fatal)? {
                eprintln!("tmdrive: the game handed off from pid {game} to pid {cur}");
                game = cur;
                verified = true;
            }
        }
        last = openplanet_ready(&lock.host, game);
        match &last {
            OpState::Ready => {
                // Never bind a game whose install was not checked.
                if !verified && !verify_started(lock, install, game).map_err(Settle::Fatal)? {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    continue;
                }
                if attempt > 1 {
                    eprintln!("tmdrive: launch attempt {attempt} succeeded");
                }
                lock.bind_game(game).map_err(|e| Settle::Retry(e.to_string()))?;
                return Ok(game);
            }
            // Another launch hits the same wall: this launch started the game, so it is stopped by its
            // pid (nothing else) and the launch fails with what to do.
            OpState::Unsupported(line) => {
                let _ = kill_pid(lock, game);
                return Err(Settle::Fatal(Error::Op(format!(
                    "Openplanet cannot initialize on this game build: {line}. Install the Openplanet \
                     release for it (openplanet.dev), then launch again. The game this launch started \
                     (pid {game}) was closed."
                ))));
            }
            // still starting, between the bootstrapper and the real game, or stalled on the login
            OpState::Stalled | OpState::NoSession => {}
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
        lock.renew();
    }
    Err(Settle::Retry(if last == OpState::NoSession {
        format!("Openplanet never started a session in the game (pid {game}) within {timeout_s}s: not loaded (a game build newer than Openplanet?), or the launcher never brought up the real game")
    } else {
        "Openplanet stalled during startup (the Nadeo login never completed)".into()
    }))
}

/// The game `pid`, which the caller's launch started, must run from
/// `install`'s executable. `Ok(true)`: it does. `Ok(false)`: it had already
/// exited when its path was read (the start-up hand-off), so there is nothing
/// to judge yet. When it runs from another install, or is ALIVE with a path
/// that cannot be read, it is killed by that pid alone and the launch fails.
fn verify_started(lock: &GameLock, install: &crate::install::Install, pid: u32) -> Result<bool> {
    use crate::install::{Running, Started};
    let running = crate::install::running_check(&lock.host, install, pid);
    let alive = match running {
        Running::Unknown => crate::install::pid_alive(&lock.host, pid),
        _ => Some(true),
    };
    match crate::install::started_verdict(install, &running, alive) {
        Started::Ours => {
            eprintln!("tmdrive: the running game (pid {pid}) is {}", install.exe_win);
            Ok(true)
        }
        Started::HandedOff => Ok(false),
        Started::Kill(why) => {
            kill_pid(lock, pid)?;
            Err(Error::Op(format!(
                "pid {pid}: {why}. Killed that pid (only it) and stopped; another launch would \
                 start it again."
            )))
        }
    }
}

/// Start the game through Steam, and return immediately.
///
/// The raw start, for callers with their own settle logic (`shootctl launch`
/// has a retry/diagnosis loop worth keeping). [`launch`] is the one that waits
/// for a stable pid and a finished Openplanet startup.
///
/// Steam, not the exe: running Trackmania.exe directly leaves Ubisoft Connect
/// to sort out entitlement, which it does by showing a modal that silently
/// prevents the game from starting.
pub fn launch_via_steam(lock: &GameLock) -> Result<()> {
    let install = crate::install::resolve_install(&lock.host)?;
    eprintln!("tmdrive: driving {}", install.summary());
    lock.host
        .read_cmd(&format!(
            "{}/Windows/explorer.exe 'steam://rungameid/{STEAM_APP_ID}' >/dev/null 2>&1 || true",
            drive_c()
        ))
        .map_err(Error::Op)?;
    lock.renew();
    Ok(())
}

/// For callers with their own settle loop (`shootctl launch`): once the game
/// their [`launch_via_steam`] started is up, check it runs from the resolved
/// install. A wrong (or unreadable) one is killed by its pid alone and this
/// fails. Returns the install it checked against.
pub fn assert_launched_install(lock: &GameLock) -> Result<crate::install::Install> {
    let install = crate::install::resolve_install(&lock.host)?;
    // The plugin already answers, so the hand-off is over; a pid that still
    // vanishes under the check is re-read a couple of times before giving up.
    for _ in 0..3 {
        let Some(pid) = crate::game_pid(&lock.host) else {
            return Err(Error::Op("no game process to check after the launch".into()));
        };
        if verify_started(lock, &install, pid)? {
            return Ok(install);
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    Err(Error::Op(
        "the game's pid kept changing under the install check; nothing was killed".into(),
    ))
}

/// Kill ONE process by its pid: the only kill used on a game this code has
/// shown it started.
pub fn kill_pid(lock: &GameLock, pid: u32) -> Result<()> {
    lock.host
        .read_cmd(&format!("{} /F /PID {pid} >/dev/null 2>&1; true", system32("taskkill.exe")))
        .map_err(Error::Op)?;
    lock.renew();
    Ok(())
}

/// Kill the game processes by image name. Low-level: callers wanting
/// diagnosis and retry (like `shootctl launch`) build on this.
pub fn kill_images(lock: &GameLock, images: &[&str]) -> Result<()> {
    for image in images {
        let _ = lock.host.read_cmd(&format!(
            "{} /F /IM {image} >/dev/null 2>&1; true",
            system32("taskkill.exe")
        ));
    }
    lock.renew();
    Ok(())
}

/// Stop the game. `taskkill` rather than a polite quit: the plugin's own quit
/// path needs a healthy script engine, which is exactly what is missing when a
/// driver needs to stop a wedged instance.
pub fn kill(lock: &GameLock) -> Result<()> {
    kill_images(lock, GAME_IMAGES)
}

/// Stop the game *and* its launcher, for a clean restart.
pub fn kill_with_launcher(lock: &GameLock) -> Result<()> {
    kill_images(lock, GAME_AND_LAUNCHER_IMAGES)
}

/// Start the game through Explorer at an explicit path.
///
/// Kept for callers that must bypass Steam (historical cells junctioned into
/// the install path). Prefer [`launch`].
pub fn launch_via_explorer(lock: &GameLock, exe_win_path: &str) -> Result<()> {
    lock.host
        .read_cmd(&format!(
            "{}/Windows/explorer.exe '{}' >/dev/null 2>&1; true",
            drive_c(),
            exe_win_path.replace('\'', "")
        ))
        .map_err(Error::Op)?;
    lock.renew();
    Ok(())
}

/// Send a command to the in-game plugin, carrying this lock's token. The
/// plugin refuses commands whose token does not match the live lock record.
pub fn plugin(lock: &GameLock, endpoint: &str, query: &str) -> Result<String> {
    let route = if query.is_empty() {
        format!("/{}", endpoint.trim_start_matches('/'))
    } else {
        format!("/{}?{}", endpoint.trim_start_matches('/'), query)
    };
    let out = crate::plugin::get(&route, 30).map_err(Error::Op);
    lock.renew();
    out
}

/// Bump a plugin source file's mtime so Openplanet (developer mode) reloads
/// it. A mutating game operation — it restarts a plugin inside the running
/// game — so it takes the guard like the rest.
pub fn touch_plugin_source(lock: &GameLock, rel_path: &str) -> Result<()> {
    if rel_path.contains("..") {
        return Err(Error::Op(format!("{rel_path}: not a plugin-relative path")));
    }
    lock.host
        .read_cmd(&format!(
            "touch '/mnt/c/Users/vjeux/OpenplanetNext/Plugins/{}'",
            rel_path.replace('\'', "")
        ))
        .map_err(Error::Op)?;
    lock.renew();
    Ok(())
}

/// Get a DRIVABLE playground for a map, the way that actually works.
///
/// The title's `PlayMap` stopped opening any map on 2026-09-23 (~01:40 PT):
/// it returns ok, the title reports ready, `ctx` sits at 0 forever, and
/// UGCErrorsLog gets an empty `<map>` line — stock maps included, across
/// restarts. The u10s session found the route that was unaffected: open the
/// map in the EDITOR, then press the editor's TEST button. That yields a real
/// playground with the player's car in it, which is all a driver needs.
///
/// This is the route every driver should use to get into a map. `play_map`
/// stays for the day PlayMap works again, but nothing here depends on it.
///
/// Waits for the editor (answering any yes/no dialog on the way), presses
/// TEST, and returns once a playground exists — or says exactly which step
/// did not happen.
pub fn enter_map_via_editor(lock: &GameLock, map_path: &str, timeout_s: u64) -> Result<String> {
    let p = crate::loadable_map_path(map_path).map_err(Error::Op)?;
    lock.host
        .read_cmd(&format!("printf '%s' '{}' > '{EDITMAP_TXT}'", p.replace('\'', "")))
        .map_err(Error::Op)?;
    let r = plugin(lock, "editmap", "")?;
    if r.contains("token-refused") {
        return Err(Error::Op(r));
    }

    // Wait for the editor with the map loaded. `/ctx` is a read and needs no
    // token; `ctx:1` is the editor, and the map name appears once it is in.
    let deadline = crate::now_s() + timeout_s;
    loop {
        if crate::now_s() >= deadline {
            let c = crate::plugin::get("/ctx", 10).unwrap_or_default();
            return Err(Error::Op(format!(
                "no editor within {timeout_s}s after /editmap; last ctx: {}",
                c.trim()
            )));
        }
        if crate::game_pid(&lock.host).is_none() {
            return Err(Error::Op("the game exited while opening the editor".into()));
        }
        let c = crate::plugin::get("/ctx", 10).unwrap_or_default();
        if c.contains("FrameAskYesNo") {
            let _ = plugin(lock, "yes", "");
        }
        if c.contains("\"ctx\":1") && c.contains("\"map\":\"") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        lock.renew();
    }
    // The editor needs a beat after the map appears before TEST is accepted.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let t = plugin(lock, "edtest", "")?;

    // Now a playground: ctx becomes 2+ (a play context inside the editor).
    loop {
        if crate::now_s() >= deadline {
            let c = crate::plugin::get("/ctx", 10).unwrap_or_default();
            return Err(Error::Op(format!(
                "TEST pressed but no playground within {timeout_s}s; last ctx: {}",
                c.trim()
            )));
        }
        if crate::game_pid(&lock.host).is_none() {
            return Err(Error::Op("the game exited after TEST".into()));
        }
        let c = crate::plugin::get("/ctx", 10).unwrap_or_default();
        if c.contains("\"playground\":true") {
            return Ok(format!("in a playground via the editor [{p}] (edtest: {})", t.trim()));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        lock.renew();
    }
}

/// GhostShooter reads the map path from this file, NOT from the request.
const EDITMAP_TXT: &str =
    "/mnt/c/Users/vjeux/OpenplanetNext/PluginStorage/GhostShooter/editmap.txt";

/// Load a map in the running game.
///
/// The `/playmap` route takes only `mode` from the query and reads the PATH
/// from `editmap.txt` — so passing the path as a query argument silently
/// loaded whatever the file happened to say last time. Reported from the MK64
/// session on 2026-09-23 after it loaded someone else's map twice.
///
/// Empty mode is deliberate: a mode name the title does not have loaded makes
/// PlayMap fail silently — it returns, the title reports ready, and no
/// playground ever appears.
pub fn play_map(lock: &GameLock, map_path: &str) -> Result<String> {
    let p = crate::loadable_map_path(map_path).map_err(Error::Op)?;
    lock.host
        .read_cmd(&format!("printf '%s' '{}' > '{EDITMAP_TXT}'", p.replace('\'', "")))
        .map_err(Error::Op)?;
    let out = plugin(lock, "playmap", "mode=")?;
    Ok(format!("{} [{}]", out.trim(), p))
}

/// Send OS-level key input to the game window.
/// Hold a key in the game window for `hold_ms`, focusing the window first.
///
/// The one input primitive every driver uses to move the car. It lived as a
/// PowerShell blob inside shootctl's playshots, which meant driving the game
/// without the lock and without any Rust type in the way; now it is a guarded
/// op like the rest. The focus dance (Alt tap, SetForegroundWindow, fall back
/// to SwitchToThisWindow) is the part that took an evening to get right --
/// keybd_event goes to the FOREGROUND window, whatever it is.
///
/// `vk` is a Windows virtual-key code: UP is 0x26, DOWN 0x28, LEFT 0x25,
/// RIGHT 0x27, and the scan code is derived for the arrows. Runs on its own
/// thread inside PowerShell, so a long hold does not block the caller.
pub fn hold_key(lock: &GameLock, vk: u8, hold_ms: u64) -> Result<String> {
    let scan: u8 = match vk {
        0x26 => 0x48, // UP
        0x28 => 0x50, // DOWN
        0x25 => 0x4B, // LEFT
        0x27 => 0x4D, // RIGHT
        0xA0 | 0x10 => 0x2A, // LSHIFT / SHIFT
        0x20 => 0x39, // SPACE
        0x08 => 0x0E, // BACKSPACE (respawn)
        0x0D => 0x1C, // ENTER
        0x2E => 0x53, // DELETE (give up)
        _ => 0,
    };
    // The script goes through a FILE, not a -Command string: three layers of
    // quoting (sh -c, PowerShell, C# member definitions) is where the
    // previous version of this spent its bugs. It is front::key_script: the
    // focus dance, then the key -- or NO key when the game still is not the
    // foreground window (taking over an idle box never types into the
    // person's apps, 2026-12-15).
    let script = crate::front::key_script(vk, scan, 1, 3, hold_ms);
    let unix_path = format!("/mnt/c/Users/vjeux/tmdrive-holdkey-{}.ps1", std::process::id());
    let win_path = unix_path.replace("/mnt/c/", "C:/");
    write_game_file_raw(&lock.host, &unix_path, &script)?;
    let ps = system32("WindowsPowerShell/v1.0/powershell.exe");
    let out = lock
        .host
        .read_cmd(&format!("'{ps}' -NoProfile -ExecutionPolicy Bypass -File '{win_path}'; rm -f '{unix_path}'"))
        .map_err(Error::Op);
    lock.renew();
    match out {
        Ok(text) if text.contains("NOT FOCUSED") => Err(Error::Op(format!(
            "no key sent: the game is not the foreground window ({})",
            crate::front::parse_front(&text).map(|f| f.describe()).unwrap_or_else(|e| e)
        ))),
        other => other,
    }
}

/// Write text to a file on the box (helper for scripts that must not be
/// quoted through a shell).
fn write_game_file_raw(host: &crate::Host, unix_path: &str, content: &str) -> Result<()> {
    // Heredoc with a quoted delimiter: no expansion of the body.
    host.read_cmd(&format!("cat > '{unix_path}' <<'TMDRIVE_EOF'
{content}
TMDRIVE_EOF
"))
        .map_err(Error::Op)?;
    Ok(())
}

/// Start an ffmpeg desktop capture on the box, detached, for `secs` seconds.
/// 1080p60 h264. A game op because it takes the box's GPU/CPU while the game
/// is being driven, and because two captures at once would fight.
pub fn start_desktop_recording(lock: &GameLock, file: &str, secs: u64) -> Result<()> {
    let f = file.replace('\'', "");
    lock.host
        .read_cmd(&format!(
            "cd /mnt/c/Users/vjeux && rm -f '{f}' && \
             setsid nohup /mnt/c/Users/vjeux/ffmpeg.exe -y -hide_banner -loglevel error \
               -f gdigrab -framerate 60 -i desktop -t {secs} \
               -vf scale=1920:-2 -c:v libx264 -preset veryfast -crf 20 -pix_fmt yuv420p '{f}' \
               > /tmp/tmdrive-rec.log 2>&1 < /dev/null & echo started"
        ))
        .map_err(Error::Op)?;
    Ok(())
}

/// Wait for the capture started by [`start_desktop_recording`] to exit.
pub fn wait_recording(lock: &GameLock, timeout: std::time::Duration) -> Result<()> {
    let deadline = crate::now_s() + timeout.as_secs();
    loop {
        let alive = lock
            .host
            // `pgrep -x` on the process NAME: a `pgrep -f` pattern matched the
            // shell running pgrep itself, and the wait never ended.
            .read_cmd("pgrep -x ffmpeg.exe >/dev/null && echo yes || echo no")
            .map_err(Error::Op)?;
        if alive.trim() == "no" {
            return Ok(());
        }
        if crate::now_s() >= deadline {
            return Err(Error::Op("the recording did not finish in time".into()));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        lock.renew();
    }
}

/// Hold the accelerator (UP) for `hold_ms`.
pub fn accelerate(lock: &GameLock, hold_ms: u64) -> Result<String> {
    hold_key(lock, 0x26, hold_ms)
}

pub fn input(lock: &GameLock, keys: &str, hold_ms: u64) -> Result<String> {
    let nav = format!("{}/Users/vjeux/hplnav.exe", drive_c());
    let out = lock
        .host
        .read_cmd(&format!("'{nav}' keys '{}' {hold_ms}", keys.replace('\'', "")))
        .map_err(Error::Op);
    lock.renew();
    out
}

/// Inject a DLL into the running game.
pub fn inject(lock: &GameLock, dll_win_path: &str) -> Result<String> {
    let ps = system32("WindowsPowerShell/v1.0/powershell.exe");
    let out = lock
        .host
        .read_cmd(&format!(
            "{ps} -ExecutionPolicy Bypass -File 'C:\\Users\\vjeux\\inject.ps1' -dll '{}'",
            dll_win_path.replace('\'', "")
        ))
        .map_err(Error::Op);
    lock.renew();
    out
}

/// Write a file into the game's own folders (plugins, maps, packs).
pub fn write_game_file(lock: &GameLock, local: &str, remote: &str) -> Result<()> {
    lock.host.push(local, remote).map_err(Error::Op)?;
    lock.renew();
    Ok(())
}


#[cfg(test)]
mod op_state_tests {
    use super::{op_state, OpState};

    /// The box's 14:23 session on 2026-12-15: Openplanet 1.29.14 on the freshly updated game.
    const UNSUPPORTED: &str = "[        Platform] [  LOG] [14:23:04.405]  Openplanet for Trackmania Next x64\n\
[        Platform] [  LOG] [14:23:04.406]  Openplanet: 1.29.14 (next, Public, 6fd4200f)\n\
[        Platform] [ TRAC] [14:23:04.406]  Process ID: 77776\n\
[        Platform] [  LOG] [14:23:11.126]  Update found and ready to install!\n\
[     GameVersion] [ERROR] [14:23:15.409]  Fatal: Unable to detect MainUpdate hook pointer.\n\
[        Platform] [ERROR] [14:23:15.410]  Unknown game version 0x000000006B0F2E93\n\
[        Platform] [ERROR] [14:23:15.410]  Openplanet can not initialize. Please report!\n";

    fn session(pid: u32, tail: &str) -> String {
        format!("[        Platform] [  LOG] [14:05:00.000]  Openplanet for Trackmania Next x64\n[        Platform] [ TRAC] [14:05:00.001]  Process ID: {pid}\n{tail}")
    }

    #[test]
    fn a_session_of_another_game_is_no_session_of_this_one() {
        // the 14:05 session (an older game) once read as the new game's READY
        let old = session(4632, "[    ScriptEngine] [  LOG] [14:05:08.000]  Loop entry initialization...\n");
        assert_eq!(op_state(&old, 4632), OpState::Ready);
        assert_eq!(op_state(&old, 88544), OpState::NoSession);
        assert_eq!(op_state("", 88544), OpState::NoSession);
    }

    #[test]
    fn an_openplanet_older_than_the_game_is_unsupported() {
        match op_state(UNSUPPORTED, 77776) {
            OpState::Unsupported(l) => assert!(l.contains("Unknown game version") || l.contains("can not initialize"), "{l}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn this_games_session_short_of_the_loop_is_stalled() {
        assert_eq!(op_state(&session(77776, "[        Platform] [  LOG] [14:05:02.000]  Initializing meta...\n"), 77776), OpState::Stalled);
    }
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    #[test]
    fn the_attempt_cap_defaults_to_480_s_and_the_environment_overrides_it() {
        assert_eq!(attempt_cap_from(None), 480);
        assert_eq!(attempt_cap_from(Some("600".into())), 600);
        assert_eq!(attempt_cap_from(Some(" 300 ".into())), 300);
        assert_eq!(attempt_cap_from(Some("5".into())), 480, "a cap under 30 s is refused");
        assert_eq!(attempt_cap_from(Some("soon".into())), 480);
    }

    #[test]
    fn a_retry_waits_on_a_live_chain_and_launches_only_once_it_is_gone() {
        assert_eq!(next_step(1, Some(true)), Step::Launch, "the first attempt always asks Steam");
        assert_eq!(next_step(2, Some(true)), Step::WaitOnChain);
        assert_eq!(next_step(2, None), Step::WaitOnChain, "no answer is not 'gone'");
        assert_eq!(next_step(3, Some(false)), Step::Launch);
    }

    #[test]
    fn the_settle_needs_three_equal_looks() {
        let mut s = Settler::default();
        assert_eq!(s.observe(Some(Some(5))), None);
        assert_eq!(s.observe(Some(Some(5))), None);
        assert_eq!(s.observe(Some(Some(5))), Some(5));
        let mut s = Settler::default();
        s.observe(Some(Some(5)));
        s.observe(Some(Some(6)));
        assert_eq!(s.observe(Some(Some(6))), None, "a new pid starts the count again");
        assert_eq!(s.observe(Some(Some(6))), Some(6));
    }

    #[test]
    fn the_settle_tolerates_one_failed_read() {
        let mut s = Settler::default();
        s.observe(Some(Some(30120)));
        s.observe(Some(Some(30120)));
        assert_eq!(s.observe(None), None, "a failed read neither counts nor resets");
        assert_eq!(s.observe(Some(Some(30120))), Some(30120));
    }

    #[test]
    fn two_failed_reads_in_a_row_reset_the_settle() {
        let mut s = Settler::default();
        s.observe(Some(Some(30120)));
        s.observe(Some(Some(30120)));
        s.observe(None);
        s.observe(None);
        assert_eq!(s.observe(Some(Some(30120))), None);
        assert_eq!(s.observe(Some(Some(30120))), None);
        assert_eq!(s.observe(Some(Some(30120))), Some(30120));
    }

    #[test]
    fn a_look_with_no_game_resets_the_settle() {
        let mut s = Settler::default();
        s.observe(Some(Some(7)));
        s.observe(Some(Some(7)));
        s.observe(Some(None));
        assert_eq!(s.observe(Some(Some(7))), None);
    }
}

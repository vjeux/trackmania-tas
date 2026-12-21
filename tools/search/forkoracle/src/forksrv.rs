//! Driver for the LD_PRELOAD fork server (`fkshim`).
//!
//! Owns the server process, the checkpoint handshake and the per-candidate
//! request/response, and can check every answer against a full from-tick-0
//! validation of the same inputs.

use std::io::{Read, Write};
use std::os::raw::c_int;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

extern "C" {
    fn pipe2(fds: *mut c_int, flags: c_int) -> c_int;
    fn dup2(old: c_int, new: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, arg: c_int) -> c_int;
    fn kill(pid: c_int, sig: c_int) -> c_int;
}
const F_SETFD: c_int = 2;
const O_CLOEXEC: c_int = 0o2000000;
const SIGKILL: c_int = 9;

/// THE ENGINE'S DECODED INPUT RECORD, read out of the engine rather than
/// guessed. One per 10 ms tick, in tick order, exactly `STRIDE` bytes:
///
/// ```text
/// +0x00 u32  flags      2 normally; the "no input for this tick" path writes
///                       2 to the BYTE at +0x1c and ORs 0x40 into the byte at
///                       +0x00 (0x119f14c / 0x119f1a2)
/// +0x04 f32  steer      (i8)steer / 127
/// +0x08 f32  gas        0.0 or 1.0
/// +0x0c f32  brake      0.0 or 1.0
/// +0x10 f32  0
/// +0x14 u32  0x3576f40e constant across every record of every tape seen
/// +0x18 u32  0
/// +0x1c u32  2
/// ```
///
/// The engine fetches a record with `shl rcx,5; movups xmm0,[rdx+rcx];
/// movups xmm1,[rdx+rcx+0x10]` at `0x119f165..0x119f16d`, so the element is 32
/// bytes starting at `array + tick*32` — and `array` is what `base` means
/// everywhere in this crate and on the wire.
///
/// **This was off by four until 2026-09-06.** The shim finds the array by
/// searching for the tape's STEER values, and it used the address of tick 0's
/// steer as the base — four bytes into the record. Nothing read a wrong field
/// (the patch wrote steer/gas/brake at the right addresses either way), but the
/// page-fault probe divided a record-aligned fault address by 32 against a base
/// that was not record-aligned, so it reported `i-1` for a fault on record `i`
/// — which is where the `probe + 1` that every resume carried came from. The
/// base is now the record base and the probe reports the record the engine is
/// about to read.
pub const STRIDE: usize = 32;
pub const REC_STEER: usize = 4;
pub const REC_GAS: usize = 8;
pub const REC_BRAKE: usize = 12;

// ---------------------------------------------------------------------------
// THE WIRE, BUILT IN ONE PLACE
//
// Every command the shim understands is encoded by exactly one function here.
// The root fork server and a savestate-tree node are two TRANSPORTS (two
// inherited pipes vs one unix socket) and they must never become two protocol
// implementations -- `tmtraj corpus dup` in this project shelled out to a
// command that did not exist and reported the whole corpus clean, and the
// standing rule from it is that one format gets one encoder.

/// `'R'`: fork, rewrite ticks `from..` with `recs`, run to the finish.
pub fn payload_run(from: usize, recs: &[Rec]) -> Vec<u8> {
    payload_tail(b'R', from, recs)
}

/// `'W'`: as `'R'`, with the armed watchdog evaluated in the child every tick.
/// Two frames come back: the validator's JSON (empty when the child aborted
/// itself) and the fixed-size summary out of the shared page.
pub fn payload_watched(from: usize, recs: &[Rec]) -> Vec<u8> {
    payload_tail(b'W', from, recs)
}

fn payload_tail(cmd: u8, from: usize, recs: &[Rec]) -> Vec<u8> {
    let mut p = Vec::with_capacity(5 + recs.len() * 16);
    p.push(cmd);
    p.extend_from_slice(&(recs.len() as u32).to_le_bytes());
    for (i, r) in recs.iter().enumerate() {
        p.extend_from_slice(&((from + i) as u32).to_le_bytes());
        p.extend_from_slice(&r.steer.to_le_bytes());
        p.extend_from_slice(&r.gas.to_le_bytes());
        p.extend_from_slice(&r.brake.to_le_bytes());
    }
    p
}

/// `'P'`: ask the engine which input record it is about to consume.
pub fn payload_probe() -> Vec<u8> {
    b"P".to_vec()
}

/// `'N'`: fork a child that does nothing. The floor under every other cost.
pub fn payload_null_fork() -> Vec<u8> {
    b"N".to_vec()
}

/// How a branch child is told to stop and become a node.
#[derive(Clone, Debug)]
pub struct BranchReq<'a> {
    /// Ticks to rewrite before resuming. **Forward-only**: the caller is
    /// responsible for every index being strictly past the parent's probed
    /// boundary, and `tree::Node::branch` refuses otherwise.
    pub from: usize,
    pub recs: &'a [Rec],
    /// How many more TICKS the child simulates before it re-enters the fork
    /// server.
    pub stop_after: u64,
    /// The driver's listening unix socket. The node connects to it and serves
    /// the same protocol down it.
    pub sock: &'a str,
    /// Where the child writes its per-tick state trace, or `""` for none.
    pub trace_path: &'a str,
    /// Memory to gather per sample: the vehicle state and the race clock.
    pub segs: &'a [(u64, u32)],
    pub sample_stride: u64,
    pub sample_max: u32,
    /// Dedup key `(offset, length)` inside the gathered record.
    pub key: (u32, u32),
    /// **A WARM NODE.** The child runs its ticks with the armed watchdog
    /// evaluating them, and the node keeps that evaluator state: a candidate
    /// forked from it later continues the SAME watched run the root would have
    /// made, with the same speed history, the same progress, the same gate
    /// record, instead of a cold evaluator that has seen nothing. It is what
    /// lets a deep fork point return the identical verdict to a shallow one.
    /// Refused with a state trace (`segs`), which uses the same per-tick hook.
    pub watched: bool,
}

/// The flag word a `'B'` payload ends with. Bit 0: `watched`.
pub const BRANCH_FLAG_WATCHED: u32 = 1;

/// `'B'`: the branch. See the shim's handler for the field order.
pub fn payload_branch(b: &BranchReq) -> Vec<u8> {
    let mut p = Vec::with_capacity(64 + b.sock.len() + b.recs.len() * 16);
    p.push(b'B');
    p.extend_from_slice(&(b.recs.len() as u32).to_le_bytes());
    p.extend_from_slice(&b.stop_after.to_le_bytes());
    p.extend_from_slice(&(b.sock.len() as u32).to_le_bytes());
    p.extend_from_slice(b.sock.as_bytes());
    p.extend_from_slice(&(b.trace_path.len() as u32).to_le_bytes());
    p.extend_from_slice(b.trace_path.as_bytes());
    p.extend_from_slice(&(b.segs.len() as u32).to_le_bytes());
    for (a, l) in b.segs {
        p.extend_from_slice(&a.to_le_bytes());
        p.extend_from_slice(&l.to_le_bytes());
    }
    p.extend_from_slice(&b.sample_stride.to_le_bytes());
    p.extend_from_slice(&b.sample_max.to_le_bytes());
    p.extend_from_slice(&b.key.1.to_le_bytes());
    p.extend_from_slice(&b.key.0.to_le_bytes());
    for (i, r) in b.recs.iter().enumerate() {
        p.extend_from_slice(&((b.from + i) as u32).to_le_bytes());
        p.extend_from_slice(&r.steer.to_le_bytes());
        p.extend_from_slice(&r.gas.to_le_bytes());
        p.extend_from_slice(&r.brake.to_le_bytes());
    }
    // Trailing flags, after the patches, so a shim that predates them reads a
    // plain branch: the same optional-tail convention `'S'` uses for its
    // budget and gate.
    p.extend_from_slice(&(if b.watched { BRANCH_FLAG_WATCHED } else { 0 }).to_le_bytes());
    p
}

/// Write one length-prefixed frame.
pub fn write_frame<W: Write>(w: &mut W, p: &[u8]) -> std::io::Result<()> {
    w.write_all(&(p.len() as u32).to_le_bytes())?;
    w.write_all(p)?;
    w.flush()
}

/// The reply to `'P'`, parsed. `Err` is a HARD ABORT for every caller: a resume
/// that rewrites an already-consumed record is a silent no-op that scores
/// exactly the incumbent's score.
pub fn parse_probe(s: &str) -> Result<usize, String> {
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("TICK ") {
            return rest.trim().parse::<usize>().map_err(|e| e.to_string());
        }
    }
    Err(format!("probe failed: {:?}", s.trim()))
}

/// One tick of engine input, in the engine's own representation.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rec {
    pub steer: f32,
    pub gas: f32,
    /// 0.0 or 1.0 -- PLUS 2.0 when the tick carries a RESPAWN (the tape's respawn
    /// event; the shim decodes brake >= 2.0 into the record's word 0 = 0x22 and
    /// writes the real brake). Use [`Rec::respawn`] / [`Rec::with_respawn`].
    pub brake: f32,
}

impl Rec {
    /// This tick also presses RESPAWN (the engine respawns the car to its last
    /// credited checkpoint about 1.0 s later, with that checkpoint's speed).
    pub fn with_respawn(mut self) -> Rec {
        if self.brake < 2.0 {
            self.brake += 2.0;
        }
        self
    }
    pub fn respawn(&self) -> bool {
        self.brake >= 2.0
    }
    /// The brake as the engine sees it (respawn flag stripped).
    pub fn brake_value(&self) -> f32 {
        if self.brake >= 2.0 { self.brake - 2.0 } else { self.brake }
    }
}

/// `brake` bit 1 (value 2) is the RESPAWN channel (2026-09-09): a tape's respawn literal rides the brake byte as
/// brake + 2 wherever inputs travel as (steer, accel, brake) bytes, and lands in the record as `with_respawn`.
pub fn rec_of(steer: u8, accel: u8, brake: u8) -> Rec {
    let r = Rec {
        steer: ((steer as i8) as f32) / 127.0,
        gas: if accel != 0 { 1.0 } else { 0.0 },
        brake: if brake & 1 != 0 { 1.0 } else { 0.0 },
    };
    if brake & 2 != 0 { r.with_respawn() } else { r }
}

/// The reference ghost's steer axis, which is all `write_key` needs of a tape.
struct SteerTape<'a> {
    steer: &'a [u8],
}

/// The key file the shim uses to find the decoded input array in its own
/// address space: the reference ghost's steer axis, plus the most distinctive
/// window in it.
pub fn write_key(path: &Path, steer: &[u8]) {
    let f = SteerTape { steer };
    let n = f.steer.len();
    const M: usize = 24;
    let mut t0 = 0usize;
    let mut best = 0usize;
    for t in 0..n.saturating_sub(M) {
        let mut seen = [false; 256];
        let mut d = 0;
        for k in 0..M {
            if !seen[f.steer[t + k] as usize] {
                seen[f.steer[t + k] as usize] = true;
                d += 1;
            }
        }
        if d > best {
            best = d;
            t0 = t;
        }
    }
    let mut out = Vec::with_capacity(12 + 4 * n);
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&(t0 as u32).to_le_bytes());
    out.extend_from_slice(&(M as u32).to_le_bytes());
    for t in 0..n {
        out.extend_from_slice(&(((f.steer[t] as i8) as f32) / 127.0).to_le_bytes());
    }
    std::fs::write(path, out).unwrap();
}

pub struct ForkServer {
    child: Child,
    cmd_w: std::fs::File,
    res_r: std::fs::File,
    /// The root's boundary once probed and checked against the clock: a stopped
    /// server never moves, so a second `boundary_tick` is the same answer and
    /// not another fork (each fork is one more chance for the open probe flake).
    boundary_cache: Option<usize>,
    pub base: u64,
    pub clock: u64,
    /// `this` captured at the validator's simulation-binding callback.
    pub validator_controller: u64,
    /// The simulation object passed in rcx at that same callback.
    pub validation_sim: u64,
    /// The engine's simulation time of the tick the stopped server is about to
    /// run -- nothing of that tick consumed. `clock` is its race tick.
    pub sim_ms: u64,
    /// The race start in simulation ms, as the engine set it in THIS process
    /// (usually 2200; not a constant -- see `clock`).
    pub race_start: u64,
    pub dir: PathBuf,
}

/// A pipe whose ends are CLOSE-ON-EXEC.
///
/// THIS MATTERS MORE THAN IT LOOKS. With a plain `pipe()` both ends leak into
/// every process spawned afterwards -- including `fk btraj`, which the search
/// runs as a subprocess, and the TrackmaniaServer that btraj then spawns. A
/// single server that outlives its driver therefore holds the write end of
/// EVERY worker's response pipe, so a worker whose own server has died never
/// sees EOF and blocks forever, and it holds btraj's stderr, so the search's
/// `Command::output()` never returns. Measured: one orphan (cwd
/// `/tmp/fk/stw/srv (deleted)`) holding six of a search's worker pipes plus the
/// stderr of a btraj that had already exited, with the search's main thread
/// parked in `read()` on it for 20 minutes.
///
/// The two ends the server really needs are handed over by `dup2` in
/// `pre_exec`, which clears CLOEXEC on the new descriptor, so nothing is lost.
fn mk_pipe() -> (c_int, c_int) {
    let mut fds = [0i32; 2];
    let r = unsafe { pipe2(fds.as_mut_ptr(), O_CLOEXEC) };
    assert_eq!(r, 0, "pipe2");
    (fds[0], fds[1])
}

/// Claim `dir` for this process, or refuse.
///
/// The lock file holds the owning pid. A stale lock (the owner is gone) is
/// taken over; a live one is an error, because the alternative -- two servers
/// rebuilding one directory -- is a silent wrong answer, not a crash.
fn take_dir_lock(dir: &Path) -> Result<(), String> {
    let _ = std::fs::create_dir_all(dir);
    let lock = dir.join(".fkowner");
    if let Ok(s) = std::fs::read_to_string(&lock) {
        if let Ok(pid) = s.trim().parse::<i32>() {
            if pid != std::process::id() as i32 && unsafe { kill(pid, 0) } == 0 {
                if std::env::var("FK_ALLOW_SHARED_WORK").is_ok() {
                    // Escape hatch used by the reliability tests, which
                    // deliberately collide two runs to prove the SECOND line of
                    // defence (the tape identity check) catches what the lock
                    // would have prevented.
                    eprintln!(
                        "FKDRV: work directory {} is in use by pid {}, continuing because \
                         FK_ALLOW_SHARED_WORK is set",
                        dir.display(),
                        pid
                    );
                } else {
                    return Err(format!(
                        "work directory {} is in use by live pid {} -- give this run its own \
                         --work directory (two servers in one directory silently swap tapes)",
                        dir.display(),
                        pid
                    ));
                }
            }
        }
    }
    std::fs::write(&lock, format!("{}\n", std::process::id())).map_err(|e| e.to_string())
}

impl Drop for ForkServer {
    /// Never leave a server behind. An orphaned TrackmaniaServer holds every
    /// descriptor it inherited -- including, before the CLOEXEC fix, other
    /// workers' pipes -- and idles at a few percent of a core for ever.
    fn drop(&mut self) {
        unsafe {
            kill(self.child.id() as c_int, SIGKILL);
        }
        let _ = self.child.wait();
        let _ = std::fs::remove_file(self.dir.join(".fkowner"));
    }
}

impl ForkServer {
    /// Lay out a worker directory holding exactly the reference ghost, start
    /// the server under the shim, and wait for it to reach the checkpoint.
    pub fn start(
        dir: &Path,
        server_dir: &Path,
        map: &Path,
        ref_ghost: &Path,
        key: &Path,
        shim: &Path,
        ckpt: u64,
    ) -> Result<ForkServer, String> {
        let replays = dir.join("UserData/Replays");
        let maps = dir.join("UserData/Maps");
        // EXCLUSIVE OWNERSHIP OF THE DIRECTORY.
        //
        // `start` rebuilds this tree from scratch, so two processes pointed at
        // one directory destroy each other's server: the loser's replay is
        // replaced by the winner's, and it goes on to simulate SOMEONE ELSE'S
        // tape with its own tail patched in -- a real, self-consistent
        // trajectory of a car that drove somewhere else, which every internal
        // check passes. That is how a hidden default (`/tmp/fk/stw`, used by
        // every `fk btraj` the search runs) corrupted 17-35% of profile
        // refreshes. Refuse to share instead of racing.
        take_dir_lock(dir)?;
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(&replays).map_err(|e| format!("{}: {}", replays.display(), e))?;
        std::fs::create_dir_all(&maps).map_err(|e| e.to_string())?;
        take_dir_lock(dir)?;
        let link = |t: PathBuf, a: PathBuf| -> Result<(), String> {
            match std::os::unix::fs::symlink(t, &a) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                Err(e) => Err(format!("symlink {}: {}", a.display(), e)),
            }
        };
        link(server_dir.join("Packs"), dir.join("Packs"))?;
        link(
            server_dir.join("TrackmaniaServer"),
            dir.join("TrackmaniaServer"),
        )?;
        link(
            map.canonicalize().map_err(|e| e.to_string())?,
            maps.join(map.file_name().unwrap()),
        )?;
        std::fs::copy(ref_ghost, replays.join("g.Ghost.Gbx")).map_err(|e| e.to_string())?;

        // The validator's own stdout (`ValidatedResult`, the finish time) goes
        // to a file rather than /dev/null: the clean-run sampler ('G') lets the
        // PARENT run to completion, and its printed time is the re-verification
        // of the very run whose telemetry was just recorded.
        let outf = std::fs::File::create(dir.join("stdout.log")).map_err(|e| e.to_string())?;
        let mut c = Command::new("./TrackmaniaServer");
        c.args(["/nodaemon", "/validatepath=."])
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::from(outf));
        let srv = ForkServer::start_raw(dir, c, key, shim, ckpt)?;
        if srv.validator_controller == 0 || srv.validation_sim == 0 {
            return Err(
                "validator simulation callback was not captured; refusing to locate a car by scan"
                    .into(),
            );
        }
        Ok(srv)
    }

    /// Launch an ARBITRARY command under the shim and complete the handshake.
    ///
    /// [`ForkServer::start`] is this plus the dedicated server's own directory
    /// layout. It is split out so the savestate tree can be exercised against a
    /// stand-in host (`shimhost`) with no game, no map and no `.Ghost.Gbx` —
    /// the fork/probe/branch machinery is process mechanics and one array in
    /// memory, and testing it should not require either an engine or a human
    /// recording. One launcher, so the two cannot drift.
    ///
    /// `dir` must already exist and be claimed by the caller. `c` must already
    /// carry its program, arguments, working directory and stdout.
    pub fn start_raw(
        dir: &Path,
        mut c: Command,
        key: &Path,
        shim: &Path,
        ckpt: u64,
    ) -> Result<ForkServer, String> {
        let (cmd_r, cmd_w) = mk_pipe();
        let (res_r, res_w) = mk_pipe();

        // The child's stderr goes to a FILE in its own directory, never to an
        // inherited pipe. Inheriting means a server that outlives its driver
        // holds that pipe open for ever, and a parent doing `Command::output()`
        // on the driver then never sees EOF -- the search's aggregation loop
        // parked in `read()` for the rest of the run, which is what "the search
        // is alive but makes no progress" actually was.
        let logf = std::fs::File::create(dir.join("server.log")).map_err(|e| e.to_string())?;
        c.env(
            "LD_PRELOAD",
            shim.canonicalize().map_err(|e| e.to_string())?,
        )
        .env("FKSHIM_CKPT", ckpt.to_string())
        .env("FKSHIM_KEY", key.canonicalize().map_err(|e| e.to_string())?)
        .env("FKSHIM_CMD_FD", "3")
        .env("FKSHIM_RES_FD", "4")
        .stderr(Stdio::from(logf));
        unsafe {
            c.pre_exec(move || {
                dup2(cmd_r, 3);
                dup2(res_w, 4);
                fcntl(3, F_SETFD, 0);
                fcntl(4, F_SETFD, 0);
                Ok(())
            });
        }
        let child = c.spawn().map_err(|e| e.to_string())?;
        unsafe {
            close(cmd_r);
            close(res_w);
        }
        use std::os::unix::io::FromRawFd;
        let cmd_w = unsafe { std::fs::File::from_raw_fd(cmd_w) };
        let res_r = unsafe { std::fs::File::from_raw_fd(res_r) };

        // From here on the child is OURS: every exit must take it with us, or
        // it becomes an orphan holding inherited descriptors open. `Drop` does
        // that, so an early `return Err` is now safe.
        let mut srv = ForkServer {
            child,
            cmd_w,
            res_r,
            base: 0,
            clock: 0,
            validator_controller: 0,
            validation_sim: 0,
            sim_ms: 0,
            race_start: 0,
            dir: dir.to_path_buf(),
            boundary_cache: None,
        };

        let hello = match read_frame(&mut srv.res_r) {
            Some(h) => h,
            None => {
                return Err(format!(
                    "server never reached the checkpoint (pid {})",
                    srv.child.id()
                ))
            }
        };
        let s = String::from_utf8_lossy(&hello).into_owned();
        let ready = parse_ready_full(&s)?;
        srv.base = ready.base;
        srv.clock = ready.clock;
        srv.validator_controller = ready.validator_controller.unwrap_or(0);
        srv.validation_sim = ready.validation_sim.unwrap_or(0);
        srv.sim_ms = ready.sim_ms;
        srv.race_start = ready.race_start;
        shim_identity_check(&srv, shim, dir)?;
        Ok(srv)
    }

    /// Fork a child from the checkpoint, rewrite ticks `from..` with `recs`,
    /// run it to the finish, and return the validator's JSON block.
    pub fn run(&mut self, from: usize, recs: &[Rec]) -> String {
        let p = payload_run(from, recs);
        write_frame(&mut self.cmd_w, &p).unwrap();
        match read_frame(&mut self.res_r) {
            Some(v) => String::from_utf8_lossy(&v).into_owned(),
            None => String::new(),
        }
    }

    /// One request, one reply, for a command with no wrapper of its own.
    pub fn raw(&mut self, p: &[u8]) -> Result<String, String> {
        write_frame(&mut self.cmd_w, p).map_err(|e| e.to_string())?;
        let v = read_frame(&mut self.res_r).ok_or("no reply")?;
        Ok(String::from_utf8_lossy(&v).into_owned())
    }

    /// THE BRANCH: fork a child that appends `req.recs`, consumes
    /// `req.stop_after` more ticks, and then re-enters the fork server
    /// on `req.sock` as a node of its own. Returns the node's pid.
    ///
    /// This call does NOT wait for the node. The server answers `BRANCHED
    /// <pid>` as soon as the fork returns and goes back to serving; the node
    /// announces itself down the socket when it gets there, which is what
    /// `tree::Tree::accept` picks up. Keeping the two apart is what lets a
    /// driver have many branches in flight at once on one server.
    pub fn branch(&mut self, req: &BranchReq) -> Result<i32, String> {
        let p = payload_branch(req);
        write_frame(&mut self.cmd_w, &p).map_err(|e| e.to_string())?;
        let v = read_frame(&mut self.res_r).ok_or("branch: no reply")?;
        parse_branched(&String::from_utf8_lossy(&v))
    }

    /// Like `run`, but the child also gathers `segs` -- a list of
    /// `(addr, len)` -- into one record every `stride` clock ticks. `key` is
    /// `(offset, length)` within the gathered record: a sample is emitted only
    /// when those bytes change.
    pub fn run_sampled_segs(
        &mut self,
        from: usize,
        recs: &[Rec],
        segs: &[(u64, u32)],
        stride: u64,
        max: u32,
        key: (u32, u32),
    ) -> (String, Vec<u8>) {
        self.run_sampled_segs_ex(from, recs, segs, stride, max, key, 0)
    }

    /// As `run_sampled_segs`, plus a simulated-time budget for the child.
    ///
    /// `budget_ticks` (0 = unlimited) caps how far the child simulates. A
    /// locate probe needs a handful of ticks, and without a cap the child runs
    /// the WHOLE remaining tape -- 43 000 ticks on this project's 440 s record,
    /// for six ticks of data.
    /// Set bit 31 of `max` to make the child exit as soon as the sample budget
    /// is spent instead of simulating on in silence.
    pub fn run_sampled_segs_ex(
        &mut self,
        from: usize,
        recs: &[Rec],
        segs: &[(u64, u32)],
        stride: u64,
        max: u32,
        key: (u32, u32),
        budget_ticks: u32,
    ) -> (String, Vec<u8>) {
        let mut p = Vec::with_capacity(33 + segs.len() * 12 + recs.len() * 16);
        p.push(b'S');
        p.extend_from_slice(&(recs.len() as u32).to_le_bytes());
        p.extend_from_slice(&(segs.len() as u32).to_le_bytes());
        p.extend_from_slice(&stride.to_le_bytes());
        p.extend_from_slice(&max.to_le_bytes());
        p.extend_from_slice(&key.1.to_le_bytes());
        p.extend_from_slice(&key.0.to_le_bytes());
        for (a, l) in segs {
            p.extend_from_slice(&a.to_le_bytes());
            p.extend_from_slice(&l.to_le_bytes());
        }
        for (i, r) in recs.iter().enumerate() {
            p.extend_from_slice(&((from + i) as u32).to_le_bytes());
            p.extend_from_slice(&r.steer.to_le_bytes());
            p.extend_from_slice(&r.gas.to_le_bytes());
            p.extend_from_slice(&r.brake.to_le_bytes());
        }
        p.extend_from_slice(&budget_ticks.to_le_bytes());
        self.cmd_w
            .write_all(&(p.len() as u32).to_le_bytes())
            .unwrap();
        self.cmd_w.write_all(&p).unwrap();
        self.cmd_w.flush().unwrap();
        let json = match read_frame(&mut self.res_r) {
            Some(v) => String::from_utf8_lossy(&v).into_owned(),
            None => String::new(),
        };
        let blob = read_frame(&mut self.res_r).unwrap_or_default();
        (json, blob)
    }

    /// `run_sampled_segs_ex` plus the 50 ms GRID GATE: sample only at instants
    /// where `(clock_at(gate.0) - gate.2) % gate.1 == 0`.
    #[allow(clippy::too_many_arguments)]
    pub fn run_sampled_segs_gated(
        &mut self,
        from: usize,
        recs: &[Rec],
        segs: &[(u64, u32)],
        stride: u64,
        max: u32,
        key: (u32, u32),
        budget_ticks: u32,
        gate: (u64, u32, u32),
    ) -> (String, Vec<u8>) {
        let mut p = Vec::with_capacity(49 + segs.len() * 12 + recs.len() * 16);
        p.push(b'S');
        p.extend_from_slice(&(recs.len() as u32).to_le_bytes());
        p.extend_from_slice(&(segs.len() as u32).to_le_bytes());
        p.extend_from_slice(&stride.to_le_bytes());
        p.extend_from_slice(&max.to_le_bytes());
        p.extend_from_slice(&key.1.to_le_bytes());
        p.extend_from_slice(&key.0.to_le_bytes());
        for (a, l) in segs {
            p.extend_from_slice(&a.to_le_bytes());
            p.extend_from_slice(&l.to_le_bytes());
        }
        for (i, r) in recs.iter().enumerate() {
            p.extend_from_slice(&((from + i) as u32).to_le_bytes());
            p.extend_from_slice(&r.steer.to_le_bytes());
            p.extend_from_slice(&r.gas.to_le_bytes());
            p.extend_from_slice(&r.brake.to_le_bytes());
        }
        p.extend_from_slice(&budget_ticks.to_le_bytes());
        p.extend_from_slice(&gate.0.to_le_bytes());
        p.extend_from_slice(&gate.1.to_le_bytes());
        p.extend_from_slice(&gate.2.to_le_bytes());
        self.cmd_w
            .write_all(&(p.len() as u32).to_le_bytes())
            .unwrap();
        self.cmd_w.write_all(&p).unwrap();
        self.cmd_w.flush().unwrap();
        let json = match read_frame(&mut self.res_r) {
            Some(v) => String::from_utf8_lossy(&v).into_owned(),
            None => String::new(),
        };
        let blob = read_frame(&mut self.res_r).unwrap_or_default();
        (json, blob)
    }

    /// THE CLEAN-RUN SAMPLER. Arm sampling in the PARENT and let it run to the
    /// end of the tape with no fork, no resume and no input patch.
    ///
    /// Returns once the server process has exited. The samples are in `path`,
    /// the validator's own output in `<dir>/stdout.log`.
    #[allow(clippy::too_many_arguments)]
    pub fn go(
        &mut self,
        segs: &[(u64, u32)],
        stride: u64,
        max: u32,
        key: (u32, u32),
        gate: (u64, u32, u32),
        path: &str,
    ) -> Result<String, String> {
        let pb = path.as_bytes();
        let mut p = Vec::with_capacity(45 + pb.len() + segs.len() * 12);
        p.push(b'G');
        p.extend_from_slice(&(segs.len() as u32).to_le_bytes());
        p.extend_from_slice(&stride.to_le_bytes());
        p.extend_from_slice(&max.to_le_bytes());
        p.extend_from_slice(&key.1.to_le_bytes());
        p.extend_from_slice(&key.0.to_le_bytes());
        p.extend_from_slice(&gate.0.to_le_bytes());
        p.extend_from_slice(&gate.1.to_le_bytes());
        p.extend_from_slice(&gate.2.to_le_bytes());
        p.extend_from_slice(&(pb.len() as u32).to_le_bytes());
        p.extend_from_slice(pb);
        for (a, l) in segs {
            p.extend_from_slice(&a.to_le_bytes());
            p.extend_from_slice(&l.to_le_bytes());
        }
        self.cmd_w
            .write_all(&(p.len() as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
        self.cmd_w.write_all(&p).map_err(|e| e.to_string())?;
        self.cmd_w.flush().map_err(|e| e.to_string())?;
        match read_frame(&mut self.res_r) {
            Some(v) if v == b"GO" => {}
            Some(v) => return Err(String::from_utf8_lossy(&v).into_owned()),
            None => return Err("server closed before acknowledging G".into()),
        }
        let st = self.child.wait().map_err(|e| e.to_string())?;
        Ok(
            std::fs::read_to_string(self.dir.join("stdout.log")).unwrap_or_default()
                + &format!("\nEXIT {:?}", st.code()),
        )
    }

    /// One contiguous window: the common case.
    pub fn run_sampled(
        &mut self,
        from: usize,
        recs: &[Rec],
        addr: u64,
        len: u32,
        stride: u64,
        max: u32,
        key: (u32, u32),
    ) -> (String, Vec<u8>) {
        self.run_sampled_segs(from, recs, &[(addr, len)], stride, max, key)
    }

    /// Tell the shim which address holds this race's finish time, so children
    /// can stop the moment the engine records one. See `crate::finish`.
    /// `last_tape_clock` is the clock of the tape's final record -- past it the
    /// engine simulates on whatever the input array holds, so nothing after it
    /// is this tape's result. It is arithmetic, not a measurement: see
    /// `crate::finish`.
    pub fn set_finish_word(&mut self, addr: u64, last_tape_clock: u64, cp: u64) -> String {
        let mut p = Vec::with_capacity(25);
        p.push(b'Y');
        p.extend_from_slice(&addr.to_le_bytes());
        p.extend_from_slice(&last_tape_clock.to_le_bytes());
        p.extend_from_slice(&cp.to_le_bytes());
        self.arm(&p)
    }

    /// Arm the watchdog: predicates, the reference line and the memory
    /// segments to watch, sent ONCE. Every later fork inherits them.
    pub fn arm(&mut self, payload: &[u8]) -> String {
        self.cmd_w
            .write_all(&(payload.len() as u32).to_le_bytes())
            .unwrap();
        self.cmd_w.write_all(payload).unwrap();
        self.cmd_w.flush().unwrap();
        match read_frame(&mut self.res_r) {
            Some(v) => String::from_utf8_lossy(&v).into_owned(),
            None => String::new(),
        }
    }

    /// Like `run`, but with the armed predicates evaluated in the child every
    /// tick. Returns the validator's JSON (empty when the child was aborted)
    /// and the raw summary block.
    pub fn run_watched(&mut self, from: usize, recs: &[Rec]) -> (String, Vec<u8>) {
        let p = payload_watched(from, recs);
        self.cmd_w
            .write_all(&(p.len() as u32).to_le_bytes())
            .unwrap();
        self.cmd_w.write_all(&p).unwrap();
        self.cmd_w.flush().unwrap();
        let json = match read_frame(&mut self.res_r) {
            Some(v) => String::from_utf8_lossy(&v).into_owned(),
            None => String::new(),
        };
        let blob = read_frame(&mut self.res_r).unwrap_or_default();
        (json, blob)
    }

    /// Fork a child that does nothing: isolates fork + child-startup cost.
    pub fn null_fork(&mut self) -> String {
        let p = b"N";
        self.cmd_w
            .write_all(&(p.len() as u32).to_le_bytes())
            .unwrap();
        self.cmd_w.write_all(p).unwrap();
        self.cmd_w.flush().unwrap();
        match read_frame(&mut self.res_r) {
            Some(v) => String::from_utf8_lossy(&v).into_owned(),
            None => String::new(),
        }
    }

    /// Ask the engine which tick it is about to consume: the first tick that is
    /// safe to rewrite at this checkpoint.
    /// Arm the sampler's pointer chain (shim command 'C').
    ///
    /// Segment 0's address is recomputed at EVERY sampled instant as
    /// `walk(root, offs) - back`, instead of being fixed when the gather
    /// starts. That is the only way to follow a car the engine reallocates
    /// mid-race: on 287431 the object a one-shot resolve names is left frozen
    /// (y stuck at 20.875, vy holding -277.794 m/s) once the 646 m freefall
    /// entity hands over to the driving one.
    ///
    /// `offs` empty disarms it, which is the default and costs one relaxed
    /// load per sample.
    pub fn arm_chain(&mut self, root: u64, back: u64, offs: &[u64]) -> Result<(), String> {
        let mut p = Vec::with_capacity(21 + offs.len() * 8);
        p.push(b'C');
        p.extend_from_slice(&root.to_le_bytes());
        p.extend_from_slice(&back.to_le_bytes());
        p.extend_from_slice(&(offs.len() as u32).to_le_bytes());
        for o in offs {
            p.extend_from_slice(&o.to_le_bytes());
        }
        write_frame(&mut self.cmd_w, &p).map_err(|e| e.to_string())?;
        let v = read_frame(&mut self.res_r).ok_or("arm_chain: no reply")?;
        let r = String::from_utf8_lossy(&v);
        if r.starts_with("CHAIN at") {
            // The shim walked it once and says where it landed. Surfacing this
            // is the difference between "the chain is wrong" and "the chain is
            // right and the sampling is wrong", which otherwise look identical
            // three layers up ("0 instants sampled").
            println!("  shim: {}", r.trim());
            Ok(())
        } else if r.starts_with("CHAIN") {
            Err(format!("arm_chain: the shim could not walk it: {}", r.trim()))
        } else {
            Err(format!("arm_chain: {}", r))
        }
    }

    pub fn probe_tick(&mut self) -> Result<usize, String> {
        // The probe forks a throwaway child; under heavy concurrent start-up
        // (20-40 servers coming up at once) that child occasionally dies before
        // it faults on the array and the reply is EMPTY. An empty reply is not
        // a boundary and not a disagreement -- it is no measurement -- so it is
        // asked again, twice; a reply with content is judged as before.
        let mut last = String::new();
        for _ in 0..3 {
            write_frame(&mut self.cmd_w, &payload_probe()).map_err(|e| e.to_string())?;
            let v = read_frame(&mut self.res_r).ok_or("probe: no reply")?;
            let s = String::from_utf8_lossy(&v).into_owned();
            if s.trim().is_empty() {
                last = s;
                continue;
            }
            return parse_probe(&s);
        }
        parse_probe(&last)
    }

    /// THE FIRST UNCONSUMED TAPE TICK, measured two independent ways and
    /// required to agree.
    ///
    /// 1. The page-fault probe: a throwaway child loses read access to the
    ///    input array and the engine faults on the record it reads next.
    ///    `(fault_addr - base) / 32` with a record-aligned base IS that record.
    /// 2. The tick hook: the server is stopped at the START of the tick whose
    ///    simulation time is `sim_ms`, and that tick copies record
    ///    `(sim_ms - race_start - start_offset_ms) / 10`.
    ///
    /// They are measured from opposite sides -- one is where the engine says it
    /// is, the other is which record it actually faults on -- so agreement is a
    /// real check and a disagreement is a hard error, never a number to pick
    /// between. It means the hook is not where TICKHOOK.md says it is, or the
    /// record layout of this build is not what `STRIDE` documents.
    pub fn boundary_tick(&mut self, start_offset_ms: i32) -> Result<usize, String> {
        if let Some(p) = self.boundary_cache {
            return Ok(p);
        }
        let probe = self.probe_tick()?;
        // A checkpoint inside the countdown stops in front of RECORD 0: before
        // race time -10 ms the engine copies record 0 verbatim as that tick's
        // input, whatever the tape says. `record_read_at` is the engine's own
        // rule, transcribed.
        let want = crate::clock::record_read_at(self.sim_ms, self.race_start, start_offset_ms);
        if probe as i64 != want {
            return Err(format!(
                "tick hook / probe disagreement: server stopped at sim_ms {} with race start {} (about to read tape tick {} with start_offset {}), but the page-fault probe says it reads record {} next",
                self.sim_ms, self.race_start, want, start_offset_ms, probe
            ));
        }
        self.boundary_cache = Some(probe);
        Ok(probe)
    }

    pub fn pid(&self) -> i32 {
        self.child.id() as i32
    }

    pub fn quit(mut self) {
        let q = b"Q";
        let _ = self.cmd_w.write_all(&(q.len() as u32).to_le_bytes());
        let _ = self.cmd_w.write_all(q);
        let _ = self.cmd_w.flush();
        // Give it a moment to exit on its own, then make sure. `Drop` runs
        // straight after this and SIGKILLs whatever is left, so a server that
        // ignores 'Q' (or never got to the command loop) cannot survive us.
        for _ in 0..50 {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
                Err(_) => return,
            }
        }
    }
}

/// Read one length-prefixed frame, with a WATCHDOG.
///
/// A blocking read here is a single point of failure for a whole search: if a
/// fork server never answers, the worker thread waiting on it is parked in
/// `anon_pipe_read` forever, and a search whose workers are all parked makes no
/// further progress while still looking alive.
///
/// OBSERVED, twice: a fork server that sails past its checkpoint and
/// settles into the dedicated server's ordinary 1x-realtime loop
/// (`do_sys_poll` + `hrtimer_nanosleep`, ~4% of a core, no children). It never
/// sends READY, and every worker on it blocks. One stalled run out of five cost
/// an entire session's compute before this was diagnosed.
///
/// So: poll with a deadline. A timeout returns None, which every caller already
/// treats as a dead server -- the worker then restarts it rather than waiting
/// on a corpse. The timeout is generous (a legitimate deep-checkpoint start
/// takes a few seconds) because a false timeout costs a restart, while too
/// short a one would thrash.
///
/// GENERIC OVER THE TRANSPORT on purpose. The root fork server talks over two
/// inherited pipes; a **tree node** (`tree::Node`) talks over one unix socket,
/// because a branch child that served its parent's pipe would race the parent
/// for every command byte. Those are two transports and they must not become
/// two protocols: this project's own history has a rule about two
/// implementations of one wire format, so both go through this function and the
/// `payload_*` builders below.
pub fn read_frame<R: Read + std::os::unix::io::AsRawFd>(f: &mut R) -> Option<Vec<u8>> {
    let ms = frame_timeout_ms();
    let t0 = std::time::Instant::now();
    if !wait_readable(f, ms) {
        eprintln!(
            "FKDRV STALL: no frame within {} ms on fd {} (waited {:.1}s) -- treating the fork server as dead",
            ms,
            f.as_raw_fd(),
            t0.elapsed().as_secs_f64()
        );
        return None;
    }
    let mut hdr = [0u8; 4];
    if f.read_exact(&mut hdr).is_err() {
        return None;
    }
    let n = u32::from_le_bytes(hdr) as usize;
    let mut v = vec![0u8; n];
    if n > 0 {
        f.read_exact(&mut v).ok()?;
    }
    Some(v)
}

/// The frame deadline, overridable with `FK_FRAME_TIMEOUT_MS` so reliability
/// studies can make a stall show up in seconds instead of minutes.
pub fn frame_timeout_ms() -> i32 {
    std::env::var("FK_FRAME_TIMEOUT_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(FRAME_TIMEOUT_MS)
}

pub const FRAME_TIMEOUT_MS: i32 = 120_000;

fn wait_readable<R: std::os::unix::io::AsRawFd>(f: &R, ms: i32) -> bool {
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    extern "C" {
        fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
    }
    let mut p = PollFd {
        fd: f.as_raw_fd(),
        events: 1, /* POLLIN */
        revents: 0,
    };
    let r = unsafe { poll(&mut p, 1, ms) };
    r > 0
}

/// `BRANCHED <pid>`, parsed.
pub fn parse_branched(s: &str) -> Result<i32, String> {
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("BRANCHED ") {
            return rest.trim().parse::<i32>().map_err(|e| e.to_string());
        }
    }
    Err(format!("branch refused: {:?}", s.trim()))
}

/// `READY <base> <clock> [<pid> [<validator-controller> <validation-sim>]]`.
///
/// The final pair is present for real Trackmania servers launched with the
/// validator hook enabled. `shimhost` deliberately omits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ready {
    pub base: u64,
    pub clock: u64,
    pub pid: Option<i32>,
    pub validator_controller: Option<u64>,
    pub validation_sim: Option<u64>,
    /// The engine's simulation time of the tick the stopped server is about to
    /// run, and the race start it is measured from.
    pub sim_ms: u64,
    pub race_start: u64,
}

pub fn parse_ready_full(s: &str) -> Result<Ready, String> {
    let mut it = s.split_whitespace();
    if it.next() != Some("READY") {
        return Err(format!("bad handshake: {}", s.trim()));
    }
    let base = it.next().unwrap_or("0").parse().unwrap_or(0);
    let clock = it.next().unwrap_or("0").parse().unwrap_or(0);
    let pid = it.next().and_then(|v| v.parse().ok());
    let validator_controller = it.next().and_then(|v| v.parse().ok()).filter(|v| *v != 0);
    let validation_sim = it.next().and_then(|v| v.parse().ok()).filter(|v| *v != 0);
    if validator_controller.is_some() != validation_sim.is_some() {
        return Err(format!(
            "incomplete validator capture in handshake: {}",
            s.trim()
        ));
    }
    // Trailing `tick <sim_ms> <race_start>`. Required: a shim that does not send
    // it is not this shim, and its `clock` means something else.
    let (sim_ms, race_start) = match (it.next(), it.next(), it.next()) {
        (Some("tick"), Some(v), Some(r)) => {
            let sim_ms: u64 = v.parse().map_err(|_| format!("bad sim_ms in handshake: {}", s.trim()))?;
            let race_start: u64 = r.parse().map_err(|_| format!("bad race_start in handshake: {}", s.trim()))?;
            // `sim_ms < race_start` is legitimate: a checkpoint inside the countdown
            // stops before race time 0. What is NOT legitimate is a race start
            // the engine never set -- the clock would then be meaningless.
            if race_start == u64::MAX || race_start == 0 {
                return Err(format!("the shim stopped before the engine set a race start: {}", s.trim()));
            }
            (sim_ms, race_start)
        }
        _ => return Err(format!("this shim did not report a tick clock: {}", s.trim())),
    };
    Ok(Ready {
        base,
        clock,
        pid,
        validator_controller,
        validation_sim,
        sim_ms,
        race_start,
    })
}

/// Compatibility parser for branch/shimhost protocol users that need only the
/// original three fields. Extra validator provenance is parsed and ignored.
pub fn parse_ready(s: &str) -> Result<(u64, u64, Option<i32>), String> {
    let r = parse_ready_full(s)?;
    Ok((r.base, r.clock, r.pid))
}

/// `(time_ms, checkpoints_reached)` from a validator JSON block.
/// The server's "never crossed the line" sentinel, as it appears in a time
/// field: a huge u32 read as an i64.
///
/// **There are two copies of this number and that is deliberate.** The other is
/// `ghost::oracle::BAD_TIME_MS`, in the crate that owns the full server
/// transcript; this crate has no dependencies at all, on purpose, because the
/// LD_PRELOAD shim compiles part of it into a game server. So the copies are
/// pinned against each other by a test instead:
/// `the_two_copies_of_the_never_crossed_sentinel_agree` in `tests/protocol.rs`,
/// where `ghost` is a dev-dependency and the merge that cannot happen in the
/// build happens in the suite.
///
/// It matters here because the fork's reply is what the STATE OBJECTIVE reads
/// to decide whether a candidate finished: a sentinel taken as a value is a
/// finish at 4 294 967.295 seconds, which the gate's top band would accept as
/// "it did the thing and finished" and the search would adopt a wreck as its
/// incumbent. The guard catches it at the bank -- the plain oracle disagrees
/// and the run stops -- but only after the ranking has been wrong.
pub const BAD_TIME_MS: i64 = 4_294_967_000;

/// Read the fork server's validator reply.
///
/// The stream is truncated and has no `FileName`, which is why this is not
/// `ghost::oracle`'s parser. What it shares is the two rules that parser was
/// built for: the time comes from `ValidatedResult` and never from the file's
/// own `DeclaredResult`, and a sentinel is not a time.
pub fn parse_result(text: &str) -> (Option<i64>, Option<u32>) {
    let mut time = None;
    let mut cps = None;
    let mut in_validated = false;
    // THE CHECKPOINT COUNT COMES FROM THE ENGINE, NOT FROM THE `Desc` LINE.
    //
    // `Desc` is a lossy print. For a mutated candidate it is almost always
    // "wrong simu" -- the ghost file's declared result no longer matches what
    // was simulated -- which this used to map to 0 checkpoints, and the plain
    // oracle cannot see a lone checkpoint at all (it reports k>=2 only; the
    // route project measured 1163 of 2453 tapes in that class). So a `Desc`
    // count is a LOWER BOUND on what the car did.
    //
    // The engine counts them itself at `participant+0xc70`, the shim publishes
    // that every tick, and the child's last value arrives as `FKCPS`. It is the
    // quantity rather than a rendering of it, it is present however the child
    // ended, and it is what every path here reports -- a run must never mix two
    // definitions of the same number.
    //
    // A DNF cps recorded before this change is a lower bound: do not compare
    // one naively with a new one (see SEARCH.md).
    // A FINISH AFTER THE TAPE'S LAST RECORD IS FLAGGED, NOT SUPPRESSED.
    //
    // Past the end the engine simulates on whatever follows the input array, so
    // such a time was not produced by this tape alone -- and the perf arm
    // measured the plain oracle giving one such tape a BATCH-DEPENDENT verdict
    // (DNF alone, 26.839 in a batch of 520).
    //
    // But it is the same time the JSON reports and the same time a full
    // validation reports: past the array both read zero-filled pages, and only
    // a reused dirty allocation differs. Returning a DNF instead cost 19 of 50
    // candidates at map 2 `tick:2380`, all of which the full validation scored
    // as finishes with the same millisecond -- and the class is not rare, since
    // the tape ends at the reference's finish and every slower candidate is in
    // it. So `FKPASTEND` rides in the output for whoever is deciding what to
    // BANK, and the verdict here stays the engine's.
    //
    // `text.contains("FKPASTEND")` is the test for that consumer.

    let engine_cps = text.lines().find_map(|l| {
        l.trim()
            .strip_prefix("FKCPS ")
            .and_then(|r| r.split_whitespace().next())
            .and_then(|v| v.parse::<u32>().ok())
    });
    // A child that ran out of tape without finishing already knows its whole
    // answer: it did not finish, and it passed this many checkpoints.
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("FKDNF cps ") {
            if let Some(v) = rest.split_whitespace().next().and_then(|s| s.parse::<u32>().ok()) {
                return (None, Some(engine_cps.unwrap_or(v)));
            }
        }
    }
    // THE CHILD MAY HAVE ANSWERED ALREADY. When the shim exits a child at the
    // finish (`FKSHIM_EXIT_AT_FINISH`), the validator never runs its print path,
    // so there is no `ValidatedResult` to read -- the answer arrives on its own
    // line instead, in the same race ms the JSON would have carried. It is not
    // an estimate: it is the engine's own result word, sub-tick interpolation
    // included (`tickhook_sig`).
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("FKFINISH race_ms ") {
            if let Some(ms) = rest.split_whitespace().next().and_then(|s| s.parse::<i64>().ok())
            {
                if (0..=BAD_TIME_MS).contains(&ms) {
                    return (Some(ms), None);
                }
            }
        }
    }
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("\"ValidatedResult\"") {
            in_validated = !t.contains("null");
        } else if in_validated && t.starts_with("\"Time\"") {
            time = t
                .split(':')
                .nth(1)
                .and_then(|s| s.trim().trim_end_matches(',').parse::<i64>().ok())
                .filter(|&ms| (0..=BAD_TIME_MS).contains(&ms));
            in_validated = false;
        }
    }
    // The engine's count wins wherever it is present; the `Desc` fallback below
    // exists only for a server with no shim (the plain oracle's own path).
    if engine_cps.is_some() {
        return (time, engine_cps);
    }
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("\"Desc\"") {
            if let Some(p) = t.find("reached some checkpoints (") {
                cps = t[p + "reached some checkpoints (".len()..]
                    .split(' ')
                    .next()
                    .and_then(|s| s.trim().parse().ok());
            } else if t.contains("wrong simu") {
                cps = Some(0);
            }
        }
    }
    (time, cps)
}

/// SHIM IDENTITY (fleet rule after the 24 phantom-finish incident, 2026-09-09): the library the server actually MAPPED
/// must be the one on disk at the shim path (a `mv` swaps the inode -- running servers keep the old code), and, when the
/// branch build's md5 is known (`FK_SHIM_MD5` env var, else a `<shim>.md5` sidecar), the on-disk md5 must match it.
/// Both facts are written to `<dir>/shim-identity.txt` and printed once per process; a mismatch refuses the server.
fn shim_identity_check(srv: &ForkServer, shim: &Path, dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let canon = shim.canonicalize().map_err(|e| e.to_string())?;
    let meta = std::fs::metadata(&canon).map_err(|e| e.to_string())?;
    let (ino, dev) = (meta.ino(), meta.dev());
    // the mapping the server holds
    let pid = srv.child.id();
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap_or_default();
    let name = canon.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut mapped_ino: Option<u64> = None;
    for l in maps.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() >= 6 && f[5].ends_with(&name) {
            mapped_ino = f[4].parse::<u64>().ok();
            break;
        }
    }
    let md5 = std::process::Command::new("md5sum").arg(&canon).output().ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.split_whitespace().next().map(|x| x.to_string()))
        .unwrap_or_else(|| "?".into());
    let expected = std::env::var("FK_SHIM_MD5").ok().filter(|s| !s.is_empty())
        .or_else(|| std::fs::read_to_string(format!("{}.md5", canon.display())).ok().and_then(|s| s.split_whitespace().next().map(|x| x.to_string())));
    let line = format!(
        "shim {} md5 {} inode {}:{} mapped-inode {} expected-md5 {}",
        canon.display(), md5, dev, ino,
        mapped_ino.map(|i| i.to_string()).unwrap_or_else(|| "?".into()),
        expected.clone().unwrap_or_else(|| "(none)".into())
    );
    let _ = std::fs::write(dir.join("shim-identity.txt"), format!("{line}\n"));
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| eprintln!("forksrv: {line}"));
    if let Some(mi) = mapped_ino {
        if mi != ino {
            return Err(format!("SHIM MISMATCH: the server mapped inode {mi} of {name} but the file on disk is inode {ino} -- the library was swapped under a running build (mv); rebuild/restart from one tree. {line}"));
        }
    }
    if let Some(e) = expected {
        if e != md5 {
            return Err(format!("SHIM MISMATCH: on-disk md5 {md5} != expected {e} (FK_SHIM_MD5 / .md5 sidecar). {line}"));
        }
    }
    Ok(())
}

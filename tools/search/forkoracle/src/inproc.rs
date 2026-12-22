//! Driver side of the in-process savestate workers (`forkshim::inproc`).
//!
//! One stopped root, N workers forked from it, and a file in /dev/shm holding
//! the jobs, the answers and the saved states. A batch is a list of jobs; a
//! job is "from this state, these inputs, tell me where the car is, and keep
//! the result as that state if I asked".

use crate::car::{self, build128415 as b};
use crate::forksrv::ForkServer;
pub use crate::inproc_wire::*;
use std::os::fd::AsRawFd;
use std::os::raw::{c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::{AcqRel, Acquire, Release, SeqCst};

extern "C" {
    fn mmap(a: *mut c_void, n: usize, p: c_int, f: c_int, fd: c_int, o: i64) -> *mut c_void;
    fn munmap(a: *mut c_void, n: usize) -> c_int;
    fn syscall(n: i64, ...) -> i64;
    fn kill(pid: c_int, sig: c_int) -> c_int;
}

pub struct Pool {
    srv: ForkServer,
    hdr: *mut Header,
    size: usize,
    path: PathBuf,
    pids: Vec<i32>,
    /// The first record a state of the base may write.
    pub from: usize,
    pub slots: usize,
    gen: u32,
    pub deaths: usize,
}
unsafe impl Send for Pool {}

const MAX_JOBS: usize = 1 << 20;
const MAX_ACTS: usize = 16 << 20;
const MAX_TRACE: usize = 4 << 20;

impl Pool {
    pub fn start(mut srv: ForkServer, start_offset_ms: i32, workers: usize, slots: usize, path: &Path) -> Result<Pool, String> {
        let from = srv.boundary_tick(start_offset_ms)?;
        let c = car::locate(&srv)?;
        let up = |x: usize| (x + 4095) & !4095;
        let jobs = up(std::mem::size_of::<Header>());
        let results = up(jobs + MAX_JOBS * std::mem::size_of::<Job>());
        let acts = up(results + MAX_JOBS * std::mem::size_of::<Res>());
        let trace = up(acts + MAX_ACTS * 4);
        let first = up(trace + MAX_TRACE * std::mem::size_of::<Res>());
        let size = first + slots * SLOT_BYTES;
        let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path).map_err(|e| e.to_string())?;
        f.set_len(size as u64).map_err(|e| e.to_string())?;
        let p = unsafe { mmap(std::ptr::null_mut(), size, 3, 1, f.as_raw_fd(), 0) };
        if p as isize == -1 {
            return Err("mmap of the shared file failed".into());
        }
        let hdr = p as *mut Header;
        unsafe {
            let h = &mut *hdr;
            h.body = c.phy + b::QUAT_IN_PHY;
            h.vis = c.phy + b::VIS_POST_IN_PHY;
            h.cps = c.participant + car::CP_COUNT_IN_PARTICIPANT;
            h.input = srv.base;
            (h.jobs, h.results, h.acts, h.trace, h.slots) = (jobs as u64, results as u64, acts as u64, trace as u64, first as u64);
            h.chunk = 4;
            h.floor = f32::NEG_INFINITY;
            h.magic = MAGIC;
        }
        let workers = workers.min(MAX_WORKERS);
        let mut s = Pool { srv, hdr, size, path: path.to_path_buf(), pids: Vec::new(), from, slots, gen: 0, deaths: 0 };
        for i in 0..workers {
            let pid = s.spawn(i)?;
            s.pids.push(pid);
        }
        s.await_ready(workers as u32)?;
        Ok(s)
    }

    fn h(&self) -> &Header {
        unsafe { &*self.hdr }
    }

    fn spawn(&mut self, i: usize) -> Result<i32, String> {
        let mut p = vec![b'I'];
        p.extend_from_slice(&(i as u32).to_le_bytes());
        p.extend_from_slice(self.path.as_os_str().as_encoded_bytes());
        crate::forksrv::parse_branched(&self.srv.raw(&p)?)
    }

    fn await_ready(&self, n: u32) -> Result<(), String> {
        let t = std::time::Instant::now();
        while self.h().ready.load(SeqCst) < n {
            if t.elapsed().as_secs() > 60 {
                return Err(format!("{} of {n} workers came up; see server.log", self.h().ready.load(SeqCst)));
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Ok(())
    }

    /// Jobs stop once the engine has credited this many gates.
    pub fn set_total(&mut self, n: u32) {
        unsafe { (*self.hdr).total = n }
    }

    /// Jobs stop early once the car is below this height.
    pub fn set_floor(&mut self, y: f32) {
        unsafe { (*self.hdr).floor = y }
    }

    pub fn race_start(&self) -> u32 {
        self.srv.race_start as u32
    }

    fn at<T>(&self, off: u64) -> *mut T {
        unsafe { (self.hdr as *mut u8).add(off as usize) as *mut T }
    }

    /// The shared pool of inputs: jobs name offsets into it.
    pub fn acts(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.at(self.h().acts), MAX_ACTS) }
    }

    pub fn trace(&self) -> &[Res] {
        unsafe { std::slice::from_raw_parts(self.at(self.h().trace), MAX_TRACE) }
    }

    pub fn run(&mut self, jobs: &[Job]) -> Vec<Res> {
        if jobs.is_empty() {
            return Vec::new();
        }
        assert!(jobs.len() <= MAX_JOBS, "{} jobs in one batch", jobs.len());
        self.gen += 1;
        let gen = self.gen;
        let h = self.h();
        // Close the counter under the new number, change what it counts, open it.
        h.next.store((gen as u64) << 32 | 0xffff_ffff, SeqCst);
        h.njobs.store(jobs.len() as u64, SeqCst);
        h.done.store(0, SeqCst);
        unsafe {
            std::ptr::copy_nonoverlapping(jobs.as_ptr(), self.at::<Job>(h.jobs), jobs.len());
            for i in 0..jobs.len() {
                (*self.at::<Res>(h.results).add(i)).flags = 0;
            }
        }
        h.next.store((gen as u64) << 32, SeqCst);
        h.gen.store(gen, SeqCst);
        unsafe { syscall(202, &h.gen as *const _, 1, i32::MAX, 0usize, 0usize, 0u32) };
        loop {
            let f = self.h().finished.load(Acquire);
            if f == gen {
                break;
            }
            let ts = [0i64, 100_000_000];
            unsafe { syscall(202, &self.h().finished as *const _, 0, f, ts.as_ptr(), 0usize, 0u32) };
            if self.h().finished.load(Acquire) != gen {
                self.bury();
            }
        }
        unsafe { std::slice::from_raw_parts(self.at::<Res>(self.h().results), jobs.len()).to_vec() }
    }

    /// A worker that died takes its chunk with it: mark those jobs, count them
    /// done, and put another worker in its place.
    fn bury(&mut self) {
        for i in 0..self.pids.len() {
            if Path::new(&format!("/proc/{}", self.pids[i])).exists() {
                continue;
            }
            self.deaths += 1;
            let h = self.h();
            let a = h.holds[i].swap(0, AcqRel);
            if a > 0 {
                let n = h.njobs.load(Acquire);
                let (a, b) = (a - 1, (a - 1 + h.chunk).min(n));
                for j in a..b {
                    let r = unsafe { &mut *self.at::<Res>(h.results).add(j as usize) };
                    if r.flags == 0 {
                        r.flags = DEAD;
                    }
                }
                if h.done.fetch_add(b - a, AcqRel) + (b - a) == n {
                    h.finished.store(self.gen, Release);
                }
            }
            let want = h.ready.load(SeqCst) + 1;
            match self.spawn(i).and_then(|p| self.await_ready(want).map(|_| p)) {
                Ok(p) => self.pids[i] = p,
                Err(e) => eprintln!("worker {i} did not come back: {e}"),
            }
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.h().quit.store(1, SeqCst);
        for p in &self.pids {
            unsafe { kill(*p, 9) };
        }
        unsafe { munmap(self.hdr as *mut c_void, self.size) };
        let _ = std::fs::remove_file(&self.path);
    }
}

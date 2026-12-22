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
use std::sync::atomic::Ordering::{Acquire, SeqCst};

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
    mother: i32,
    workers: usize,
    /// The first record a state of the base may write.
    pub from: usize,
    pub slots: usize,
    gen: u32,
}
unsafe impl Send for Pool {}

const MAX_JOBS: usize = 1 << 20;
const MAX_ACTS: usize = 16 << 20;
const MAX_TRACE: usize = 4 << 20;
const MAX_POSES: usize = 1 << 18;
const MAX_PATCHES: usize = 1 << 13;

impl Pool {
    pub fn start(mut srv: ForkServer, start_offset_ms: i32, workers: usize, slots: usize, path: &Path) -> Result<Pool, String> {
        let from = srv.boundary_tick(start_offset_ms)?;
        let c = car::locate(&srv)?;
        let up = |x: usize| (x + 4095) & !4095;
        let jobs = up(std::mem::size_of::<Header>());
        let results = up(jobs + MAX_JOBS * std::mem::size_of::<Job>());
        let acts = up(results + MAX_JOBS * std::mem::size_of::<Res>());
        let trace = up(acts + MAX_ACTS * 4);
        let poses = up(trace + MAX_TRACE * std::mem::size_of::<Res>());
        let patches = up(poses + MAX_POSES * POSE_BYTES);
        let first = up(patches + MAX_PATCHES * PATCH_BYTES);
        let bodyrec = c.body.ok_or("the car has no body at the start")?.addr;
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
            h.wheels = c.phy + b::WHEELS_IN_PHY;
            h.cps = c.participant + car::CP_COUNT_IN_PARTICIPANT;
            h.input = srv.base;
            (h.jobs, h.results, h.acts, h.trace, h.slots) = (jobs as u64, results as u64, acts as u64, trace as u64, first as u64);
            h.bodyrec = bodyrec;
            h.poses = poses as u64;
            h.car = c.phy;
            h.patches = patches as u64;
            h.chunk = 12;
            h.floor = f32::NEG_INFINITY;
            h.magic = MAGIC;
        }
        let workers = workers.min(MAX_WORKERS);
        let mut s = Pool { srv, hdr, size, path: path.to_path_buf(), mother: 0, workers, from, slots, gen: 0 };
        s.mother = s.spawn(workers)?;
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

    /// Put a pose in the pool: `(w,x,y,z)`, position, velocity, spin.
    pub fn set_pose(&mut self, i: usize, st: &crate::inject::BodyState) {
        assert!(i < MAX_POSES);
        let mut b = Vec::with_capacity(POSE_BYTES);
        b.extend_from_slice(&st.record());
        for f in st.quat_wxyz.iter().chain(&st.pos).chain(&st.vel).chain(&st.ang_vel) {
            b.extend_from_slice(&f.to_le_bytes());
        }
        unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), self.at::<u8>(self.h().poses).add(i * POSE_BYTES), POSE_BYTES) }
    }

    /// Image `i` of the car's block, as words; and which of them a job writes.
    pub fn image(&self, i: usize) -> Vec<u32> {
        assert!(i < MAX_PATCHES);
        unsafe { std::slice::from_raw_parts(self.at::<u8>(self.h().patches).add(i * PATCH_BYTES) as *const u32, CAR_BYTES / 4).to_vec() }
    }

    pub fn set_patch(&mut self, i: usize, words: &[(usize, u32)]) {
        assert!(i < MAX_PATCHES);
        unsafe {
            let p = self.at::<u8>(self.h().patches).add(i * PATCH_BYTES);
            std::ptr::write_bytes(p.add(CAR_BYTES), 0, CAR_BYTES / 32);
            for &(k, w) in words {
                *(p as *mut u32).add(k) = w;
                *p.add(CAR_BYTES + k / 8) |= 1 << (k % 8);
            }
        }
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
            if !Path::new(&format!("/proc/{}", self.mother)).exists() {
                panic!("the savestate workers are gone; see {}", self.path.display());
            }
        }
        unsafe { std::slice::from_raw_parts(self.at::<Res>(self.h().results), jobs.len()).to_vec() }
    }

    /// 64-byte lines a saved state differs from the base in.
    pub fn lines(&self, slot: usize) -> u64 {
        unsafe { *self.at::<u64>(self.h().slots + (slot * SLOT_BYTES) as u64) }
    }

    /// Workers that died so far; the mother replaces them (`forkshim::inproc`).
    pub fn deaths(&self) -> usize {
        self.h().deaths.load(SeqCst) as usize
    }

    pub fn workers(&self) -> usize {
        self.workers
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.h().quit.store(1, SeqCst);
        unsafe { kill(self.mother, 9) };
        unsafe { munmap(self.hdr as *mut c_void, self.size) };
        let _ = std::fs::remove_file(&self.path);
    }
}

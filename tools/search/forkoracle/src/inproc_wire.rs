// The shared-memory layout between the driver (`forkoracle::inproc`) and the
// in-process savestate workers (`forkshim::inproc`). `#[path]`-included by the
// shim, which has no dependencies by design. One file, so the two sides cannot
// drift.

use std::sync::atomic::{AtomicU32, AtomicU64};

pub const MAGIC: u64 = 0x3130_5350_464b_4e49;
pub const PAGE: usize = 4096;
/// Pages one state may differ from the base in. Measured: ~110 after 15 s.
pub const SLOT_PAGES: usize = 384;
pub const SLOT_STACK: usize = 64 << 10;
pub const SLOT_BYTES: usize = PAGE + SLOT_STACK + SLOT_PAGES * PAGE;
/// "No slot": as a parent, the base state itself; as an output, do not save.
pub const NONE: u32 = u32::MAX;
pub const MAX_WORKERS: usize = 256;

#[repr(C)]
pub struct Header {
    pub magic: u64,
    /// 13 f32: quaternion wxyz, position, velocity, angular velocity.
    pub body: u64,
    pub vis: u64,
    pub cps: u64,
    /// u32: the finish in simulation ms, u32::MAX until there is one.
    pub finish: u64,
    /// The decoded input array, 32 bytes a record.
    pub input: u64,
    pub jobs: u64,
    pub results: u64,
    pub acts: u64,
    pub trace: u64,
    pub slots: u64,
    pub chunk: u64,
    /// A job stops early below this height.
    pub floor: f32,
    pub pad: u32,
    pub njobs: AtomicU64,
    pub next: AtomicU64,
    pub done: AtomicU64,
    pub gen: AtomicU32,
    pub ready: AtomicU32,
    pub quit: AtomicU32,
    pub finished: AtomicU32,
    /// Per worker: the first job of the chunk it holds, plus one.
    pub holds: [AtomicU64; MAX_WORKERS],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Job {
    pub parent: u32,
    pub out: u32,
    /// The first record to write: the boundary of `parent`.
    pub from: u32,
    pub n: u32,
    /// Offset into the acts pool.
    pub acts: u32,
    /// Offset into the trace pool, one `Res` a tick, or NONE.
    pub trace: u32,
}

pub const OK: u32 = 1 << 16;
pub const FELL: u32 = 1 << 17;
pub const TOO_BIG: u32 = 1 << 18;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Res {
    pub q: [f32; 4],
    pub p: [f32; 3],
    pub v: [f32; 3],
    pub w: [f32; 3],
    pub cps: u32,
    /// Simulation ms, u32::MAX = not finished.
    pub finish: u32,
    pub ticks: u32,
    /// bits 0-3 wheels down, 4 ground contact, 8-9 reactor level, 10-11
    /// reactor type, 16.. status.
    pub flags: u32,
}

/// One tick of input: steer i8, gas bit 8, brake bit 9.
pub fn pack(steer: i8, gas: bool, brake: bool) -> u32 {
    steer as u8 as u32 | (gas as u32) << 8 | (brake as u32) << 9
}

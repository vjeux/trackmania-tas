// The shared-memory layout between the driver (`forkoracle::inproc`) and the
// in-process savestate workers (`forkshim::inproc`). `#[path]`-included by the
// shim, which has no dependencies by design. One file, so the two sides cannot
// drift.

use std::sync::atomic::{AtomicU32, AtomicU64};

pub const MAGIC: u64 = 0x3130_5350_464b_4e49;
pub const PAGE: usize = 4096;
/// From the hook to the top of the stack, environment included. Measured: 84 KB.
pub const SLOT_STACK: usize = 128 << 10;
/// A state is the 64-byte lines in which it differs from the base: a head
/// (count, rsp), then address and content of each.
pub const LINE: usize = 64;
pub const LINE_REC: usize = 8 + LINE;
pub const SLOT_LINES: usize = 7000;
pub const SLOT_BYTES: usize = (16 + SLOT_LINES * LINE_REC + PAGE - 1) & !(PAGE - 1);
/// "No slot": as a parent, the base state itself; as an output, do not save.
pub const NONE: u32 = u32::MAX;
pub const MAX_WORKERS: usize = 256;

#[repr(C)]
pub struct Header {
    pub magic: u64,
    /// 13 f32: quaternion wxyz, position, velocity, angular velocity.
    pub body: u64,
    pub vis: u64,
    /// The four wheel blocks, 0xb8 apart; the live contact flag is at +0x30.
    pub wheels: u64,
    pub cps: u64,
    /// The decoded input array, 32 bytes a record.
    pub input: u64,
    pub jobs: u64,
    pub results: u64,
    pub acts: u64,
    pub trace: u64,
    pub slots: u64,
    /// The dyna body record, and the pool of poses a job may start from.
    pub bodyrec: u64,
    pub poses: u64,
    /// The car's physics block, and the pool of images of it.
    pub car: u64,
    pub patches: u64,
    pub chunk: u64,
    /// A job stops early below this height.
    pub floor: f32,
    /// Gates of the whole race, finish included: a job stops once the engine
    /// has credited this many. 0 = never.
    pub total: u32,
    pub njobs: AtomicU64,
    pub next: AtomicU64,
    pub done: AtomicU64,
    pub gen: AtomicU32,
    pub ready: AtomicU32,
    pub quit: AtomicU32,
    pub finished: AtomicU32,
    /// Per worker: the first job of the chunk it holds, plus one.
    pub holds: [AtomicU64; MAX_WORKERS],
    pub deaths: AtomicU32,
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
    /// Index of a pose to put the car in before the first tick, or NONE.
    pub pose: u32,
    /// Words of the car's block to overwrite before the first tick, or NONE.
    pub patch: u32,
    /// Where to leave an image of the car's block at the end, or NONE.
    pub dump: u32,
}

impl Job {
    pub const NEW: Job = Job { parent: NONE, out: NONE, from: 0, n: 0, acts: 0, trace: NONE, pose: NONE, patch: NONE, dump: NONE };
}

/// The car's physics block, and one bit a word: write this one.
pub const CAR_BYTES: usize = 0x2200;
pub const PATCH_BYTES: usize = CAR_BYTES + CAR_BYTES / 32;

/// The 88-byte body record and the vehicle's own 52-byte copy of it.
pub const POSE_BYTES: usize = 88 + 52;

pub const OK: u32 = 1 << 16;
pub const FELL: u32 = 1 << 17;
pub const TOO_BIG: u32 = 1 << 18;
/// The worker died on this job.
pub const DEAD: u32 = 1 << 19;
/// The engine ended the run inside this job; the state cannot be continued.
pub const ENDED: u32 = 1 << 20;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Res {
    pub q: [f32; 4],
    pub p: [f32; 3],
    pub v: [f32; 3],
    pub w: [f32; 3],
    pub cps: u32,
    /// The tick of this job on which the last gate was credited, u32::MAX = not
    /// finished. The millisecond is the plain server's to say.
    pub finish: u32,
    pub ticks: u32,
    /// bits 0-3 wheels touching now, 4 ground contact, 5 reactor ground mode, 6
    /// reactor inputs X, 7 on water, 8-9 reactor level, 10-11
    /// reactor type, 16.. status.
    pub flags: u32,
    /// `ReactorAirControl`.
    pub air: [f32; 3],
    /// The race clock (ms) at which the reactor began to feel the surface under
    /// it, 0 = it does not now. Its push near a surface is full for 0.7 s from
    /// there and gone by 1.5 s; one thruster that loses the surface starts it
    /// again (`tmbeam lab --sweep age=..`).
    pub felt: u32,
    /// The race clock (ms) at which the reactor ends.
    pub until: u32,
    /// The race clock until which the car does not listen to steering in the
    /// air: 1.5 s after it leaves water. u32::MAX = never been in any.
    pub deaf: u32,
}

/// One tick of input: steer i8, gas bit 8, brake bit 9.
pub fn pack(steer: i8, gas: bool, brake: bool) -> u32 {
    steer as u8 as u32 | (gas as u32) << 8 | (brake as u32) << 9
}

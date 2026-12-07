//! Safe wrapper over cpp/fvbridge.cpp: ForeverValidator's PhysicsSandbox,
//! the bit-exact TMNF/TMUF physics (one tick = 10 ms).
#![allow(dead_code)]

use std::ffi::{c_char, CString};

pub const ACT_UNMAPPED: u8 = 0;
pub const ACT_ACCELERATE: u8 = 1;
pub const ACT_GAS: u8 = 2;
pub const ACT_BRAKE: u8 = 3;
pub const ACT_STEER: u8 = 4;
pub const ACT_STEER_LEFT: u8 = 5;
pub const ACT_STEER_RIGHT: u8 = 6;
pub const ACT_RACE_RUNNING: u8 = 7;
pub const ACT_FINISH_LINE: u8 = 8;
pub const ACT_RESPAWN: u8 = 9;

pub const KIND_NONE: u8 = 0;
pub const KIND_SWITCH: u8 = 1;
pub const KIND_ANALOG: u8 = 2;

pub const SW_RELEASED: u8 = 0;
pub const SW_PRESSED: u8 = 1;

pub const STEER_FULL: i32 = 65536;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Event {
    pub time_ms: i32,
    pub action: u8,
    pub kind: u8,
    pub sw: u8,
    pub pad: u8,
    pub analog: i32,
}

impl Event {
    pub fn switch(time_ms: i32, action: u8, pressed: bool) -> Event {
        Event { time_ms, action, kind: KIND_SWITCH, sw: if pressed { SW_PRESSED } else { SW_RELEASED }, pad: 0, analog: 0 }
    }
    pub fn steer(time_ms: i32, value: i32) -> Event {
        Event { time_ms, action: ACT_STEER, kind: KIND_ANALOG, sw: 0, pad: 0, analog: value }
    }
    pub fn is_structural(&self) -> bool {
        matches!(self.action, ACT_RACE_RUNNING | ACT_FINISH_LINE | ACT_UNMAPPED)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    pub tick: u64,
    pub time_ms: u64,
    pub quat: [f32; 4],
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub angvel: [f32; 3],
    pub local_speed: [f32; 3],
    pub signed_speed: f32,
    pub turbo: f32,
    pub rpm: f32,
    pub turning_rate: f32,
    pub accelerate: f32,
    pub brake: f32,
    pub steering: f32,
    pub gear: i32,
    pub finish_time_ms: i32,
    pub cps: u32,
    pub cps_total: u32,
    pub respawns: u32,
    pub cp_events: u32,
    pub wheel_surface: [u16; 4],
    pub wheel_contact: [u8; 4],
    pub wheel_has_surface: [u8; 4],
    pub wheel_sliding: [u8; 4],
    pub lateral_contact: u8,
    pub sliding: u8,
    pub free_wheeling: u8,
    pub race_completed: u8,
}

impl State {
    pub fn speed(&self) -> f32 {
        (self.vel[0] * self.vel[0] + self.vel[1] * self.vel[1] + self.vel[2] * self.vel[2]).sqrt()
    }
    pub fn speed_kmh(&self) -> f32 {
        self.speed() * 3.6
    }
    pub fn wheels_on_ground(&self) -> u32 {
        self.wheel_contact.iter().map(|&w| w as u32).sum()
    }
    /// Rotate a car-local vector into the world by the car's quaternion.
    pub fn rotate(&self, v: [f32; 3]) -> [f32; 3] {
        let [x, y, z, w] = self.quat;
        let (vx, vy, vz) = (v[0], v[1], v[2]);
        // t = 2 * cross(q.xyz, v); v' = v + w * t + cross(q.xyz, t)
        let tx = 2.0 * (y * vz - z * vy);
        let ty = 2.0 * (z * vx - x * vz);
        let tz = 2.0 * (x * vy - y * vx);
        [
            vx + w * tx + (y * tz - z * ty),
            vy + w * ty + (z * tx - x * tz),
            vz + w * tz + (x * ty - y * tx),
        ]
    }
    /// Car axes in world space: (left/right x, up y, forward z) as TMNF's car frame.
    pub fn axes(&self) -> ([f32; 3], [f32; 3], [f32; 3]) {
        (self.rotate([1.0, 0.0, 0.0]), self.rotate([0.0, 1.0, 0.0]), self.rotate([0.0, 0.0, 1.0]))
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Triangle {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub c: [f32; 3],
    pub material: u8,
    pub role: u8,
    pub slot: u16,
}

#[repr(C)]
struct FvbSim {
    _private: [u8; 0],
}
#[repr(C)]
struct FvbSnap {
    _private: [u8; 0],
}

extern "C" {
    fn fvb_open(packs: *const c_char, scenario: *const c_char, horizon_ms: u32, backend: u32, mode: u32, err: *mut c_char, err_len: usize) -> *mut FvbSim;
    fn fvb_clone(source: *mut FvbSim, err: *mut c_char, err_len: usize) -> *mut FvbSim;
    fn fvb_free(sim: *mut FvbSim);
    fn fvb_race_start_ms(sim: *const FvbSim) -> i64;
    fn fvb_canonical(sim: *const FvbSim, out: *mut Event, cap: usize) -> usize;
    fn fvb_read_inputs(sim: *const FvbSim, out: *mut Event, cap: usize) -> usize;
    fn fvb_reset(sim: *mut FvbSim, out: *mut State, err: *mut c_char, err_len: usize) -> i32;
    fn fvb_set_inputs(sim: *mut FvbSim, events: *const Event, n: usize, err: *mut c_char, err_len: usize) -> i32;
    fn fvb_step(sim: *mut FvbSim, ticks: u32, out: *mut State, err: *mut c_char, err_len: usize) -> i32;
    fn fvb_read_state(sim: *const FvbSim, out: *mut State) -> i32;
    fn fvb_capture(sim: *const FvbSim) -> *mut FvbSnap;
    fn fvb_restore(sim: *mut FvbSim, snap: *const FvbSnap, out: *mut State, err: *mut c_char, err_len: usize) -> i32;
    fn fvb_snap_free(snap: *mut FvbSnap);
    fn fvb_scene(sim: *const FvbSim, out: *mut Triangle, cap: usize) -> usize;
    fn fvb_car_shapes(sim: *const FvbSim, out: *mut f32, cap: usize) -> usize;
}

fn err_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

#[derive(Clone, Copy, Debug)]
pub enum Backend {
    Reference = 0,
    OptimizedCpu = 1,
}

pub struct Sim {
    ptr: *mut FvbSim,
}

// A Sim is used by one thread at a time; the engine keeps no thread-local state.
unsafe impl Send for Sim {}

pub struct Snap {
    ptr: *mut FvbSnap,
}
unsafe impl Send for Snap {}
unsafe impl Sync for Snap {}

impl Drop for Snap {
    fn drop(&mut self) {
        unsafe { fvb_snap_free(self.ptr) }
    }
}

impl Drop for Sim {
    fn drop(&mut self) {
        unsafe { fvb_free(self.ptr) }
    }
}

impl Sim {
    /// mode 0: canonical timeline (map or replay as a scenario, horizon required);
    /// mode 1: a replay on its recorded timeline (to read its inputs).
    pub fn open(packs: &str, scenario: &str, horizon_ms: u32, backend: Backend, mode: u32) -> Result<Sim, String> {
        let packs = CString::new(packs).map_err(|e| e.to_string())?;
        let scenario = CString::new(scenario).map_err(|e| e.to_string())?;
        let mut err = vec![0u8; 2048];
        let ptr = unsafe { fvb_open(packs.as_ptr(), scenario.as_ptr(), horizon_ms, backend as u32, mode, err.as_mut_ptr() as *mut c_char, err.len()) };
        if ptr.is_null() {
            return Err(err_string(&err));
        }
        Ok(Sim { ptr })
    }

    pub fn try_clone(&mut self) -> Result<Sim, String> {
        let mut err = vec![0u8; 2048];
        let ptr = unsafe { fvb_clone(self.ptr, err.as_mut_ptr() as *mut c_char, err.len()) };
        if ptr.is_null() {
            return Err(err_string(&err));
        }
        Ok(Sim { ptr })
    }

    pub fn race_start_ms(&self) -> i64 {
        unsafe { fvb_race_start_ms(self.ptr) }
    }

    /// Race clock of a simulation time: the first input acts one tick after
    /// the race start (ForeverTAS's user timeline).
    pub fn race_time(&self, sim_ms: u64) -> i64 {
        sim_ms as i64 - self.race_start_ms() - 10
    }

    pub fn canonical(&self) -> Vec<Event> {
        let n = unsafe { fvb_canonical(self.ptr, std::ptr::null_mut(), 0) };
        let mut v = vec![Event::default(); n];
        unsafe { fvb_canonical(self.ptr, v.as_mut_ptr(), n) };
        v
    }

    pub fn read_inputs(&self) -> Vec<Event> {
        let n = unsafe { fvb_read_inputs(self.ptr, std::ptr::null_mut(), 0) };
        let mut v = vec![Event::default(); n];
        unsafe { fvb_read_inputs(self.ptr, v.as_mut_ptr(), n) };
        v
    }

    pub fn reset(&mut self) -> Result<State, String> {
        let mut st = State::default();
        let mut err = vec![0u8; 1024];
        let r = unsafe { fvb_reset(self.ptr, &mut st, err.as_mut_ptr() as *mut c_char, err.len()) };
        if r != 0 {
            return Err(err_string(&err));
        }
        Ok(st)
    }

    pub fn set_inputs(&mut self, events: &[Event]) -> Result<(), String> {
        let mut err = vec![0u8; 1024];
        let r = unsafe { fvb_set_inputs(self.ptr, events.as_ptr(), events.len(), err.as_mut_ptr() as *mut c_char, err.len()) };
        if r != 0 {
            return Err(err_string(&err));
        }
        Ok(())
    }

    pub fn step(&mut self, ticks: u32) -> Result<State, String> {
        let mut st = State::default();
        let mut err = vec![0u8; 1024];
        let r = unsafe { fvb_step(self.ptr, ticks, &mut st, err.as_mut_ptr() as *mut c_char, err.len()) };
        if r != 0 {
            return Err(err_string(&err));
        }
        Ok(st)
    }

    pub fn state(&self) -> State {
        let mut st = State::default();
        unsafe { fvb_read_state(self.ptr, &mut st) };
        st
    }

    pub fn capture(&self) -> Snap {
        let ptr = unsafe { fvb_capture(self.ptr) };
        assert!(!ptr.is_null(), "CaptureState failed");
        Snap { ptr }
    }

    pub fn restore(&mut self, snap: &Snap) -> Result<State, String> {
        let mut st = State::default();
        let mut err = vec![0u8; 1024];
        let r = unsafe { fvb_restore(self.ptr, snap.ptr, &mut st, err.as_mut_ptr() as *mut c_char, err.len()) };
        if r != 0 {
            return Err(err_string(&err));
        }
        Ok(st)
    }

    pub fn scene(&self) -> Vec<Triangle> {
        let n = unsafe { fvb_scene(self.ptr, std::ptr::null_mut(), 0) };
        let mut v = vec![Triangle::default(); n];
        unsafe { fvb_scene(self.ptr, v.as_mut_ptr(), n) };
        v
    }

    pub fn car_shapes(&self) -> Vec<[f32; 10]> {
        let n = unsafe { fvb_car_shapes(self.ptr, std::ptr::null_mut(), 0) };
        let mut v = vec![[0f32; 10]; n];
        unsafe { fvb_car_shapes(self.ptr, v.as_mut_ptr() as *mut f32, n) };
        v
    }
}

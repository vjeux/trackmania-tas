//! Evaluate keyboard tapes laid after a human prefix, from a snapshot, on
//! all cores. The geometry constants are A07-Race's (from `slice`/`scene`):
//! the corridor floor is y 64; the climb wall's corridor face is the plane
//! z = 481.345 (x 288..448, y 64..80); behind it, between the tall side walls
//! at x 416 and 448, a curved ramp rises to the wall top (y 80) and leads to
//! the finish platform (y 72) and the finish at z ~372.
#![allow(dead_code)]

use crate::fv::*;
use crate::script::{self, KeyTape};
use crate::wheel_world;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

pub const WALL_Z: f32 = 481.345;
pub const WALL_TOP: f32 = 80.0;
pub const FLOOR_Y: f32 = 64.0;
pub const WHEEL_R: f32 = 0.364;
pub const FIN_X0: f32 = 416.0;
pub const FIN_X1: f32 = 448.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct Outcome {
    /// First tick (race ms) the front-left wheel touches the wall face; -1 never.
    pub contact_ms: i64,
    pub contact_kmh: f32,
    /// Car yaw into the wall at first contact (deg; 0 = along +x, 90 = nose straight into the wall).
    pub contact_yaw: f32,
    pub contact_x: f32,
    /// Ticks the front-left wheel spends touching the wall face (wheel in contact, within 5 cm of tangent).
    pub wall_ticks: u32,
    /// ...of which with the other three wheels in the air ("stuck": only the wall holds the car).
    pub stuck_ticks: u32,
    /// Highest car y while still on the corridor side of the wall (z > 480.5).
    pub y_max: f32,
    pub x_at_ymax: f32,
    pub t_at_ymax: i64,
    /// First tick the car is over the wall top into the finish area; -1 never.
    pub over_ms: i64,
    pub over_x: f32,
    pub finish_ms: i64,
    pub end_ms: i64,
    pub cps: u32,
    /// How far past the wall line (483.5 - z) the car got while high (y >= 79) inside the finish x-range.
    pub over_progress: f32,
    /// Furthest x reached while high (y >= 78.5) on or above the wall.
    pub x_high: f32,
}

impl Outcome {
    pub fn header() -> &'static str {
        "contact_ms\tcontact_kmh\tcontact_yaw\tcontact_x\twall_ticks\tstuck_ticks\ty_max\tx_at_ymax\tt_at_ymax\tover_ms\tover_x\tfinish_ms\tend_ms\tover_progress\tx_high"
    }
    pub fn row(&self) -> String {
        format!(
            "{}\t{:.1}\t{:.1}\t{:.1}\t{}\t{}\t{:.2}\t{:.1}\t{}\t{}\t{:.1}\t{}\t{}\t{:.2}\t{:.1}",
            self.contact_ms, self.contact_kmh, self.contact_yaw, self.contact_x, self.wall_ticks, self.stuck_ticks, self.y_max, self.x_at_ymax, self.t_at_ymax, self.over_ms, self.over_x, self.finish_ms, self.end_ms, self.over_progress, self.x_high
        )
    }
}

/// A human run's inputs up to `cut_user_ms` (race clock), and the key state
/// it leaves in force there.
#[derive(Clone)]
pub struct Prefix {
    pub events: Vec<Event>,
    pub cut_user_ms: i64,
    pub cut_sim: i32,
    pub origin: i64,
    pub keys: (bool, bool, i8),
}

impl Prefix {
    pub fn new(canonical: &[Event], script_text: &str, cut_user_ms: i64) -> Result<Prefix, String> {
        let cmds = script::parse(script_text)?;
        let all = script::build_events(canonical, &cmds);
        let origin = script::origin_ms(canonical);
        let cut_sim = script::sim_time(origin, cut_user_ms);
        let events: Vec<Event> = all.iter().copied().filter(|e| e.time_ms < cut_sim || e.is_structural() && e.time_ms < cut_sim).collect();
        let mut keys = (false, false, 0i8);
        for e in &events {
            match (e.action, e.kind) {
                (ACT_ACCELERATE, KIND_SWITCH) => keys.0 = e.sw != SW_RELEASED,
                (ACT_BRAKE, KIND_SWITCH) => keys.1 = e.sw != SW_RELEASED,
                (ACT_STEER, KIND_ANALOG) => keys.2 = (e.analog.signum()) as i8,
                _ => {}
            }
        }
        // keep the structural events after the cut (race-running / finish markers) too
        let mut events = events;
        events.extend(all.iter().copied().filter(|e| e.time_ms >= cut_sim && e.is_structural()));
        events.sort_by_key(|e| e.time_ms);
        Ok(Prefix { events, cut_user_ms, cut_sim, origin, keys })
    }

    /// Prefix events, then the tape's (its first tick always states all three keys).
    pub fn with_tape(&self, tape: &KeyTape) -> Vec<Event> {
        let mut ev: Vec<Event> = self.events.clone();
        let t0 = script::sim_time(self.origin, tape.start_ms);
        if let Some(&(a, b, s)) = tape.ticks.first() {
            ev.push(Event::switch(t0, ACT_ACCELERATE, a));
            ev.push(Event::switch(t0, ACT_BRAKE, b));
            ev.push(Event::steer(t0, s as i32 * STEER_FULL));
            let rest = KeyTape { start_ms: tape.start_ms + script::TICK_MS, ticks: tape.ticks[1..].to_vec() };
            ev.extend(rest.to_events(self.origin, (a, b, s)));
        }
        ev.sort_by_key(|e| e.time_ms);
        ev
    }
}

pub struct Worker {
    pub sim: Sim,
    snap: Snap,
    pub prefix: Prefix,
}

pub struct EvalOpts {
    pub limit_ms: i64,
    /// Stop early when nothing touched the wall by this race time.
    pub contact_deadline_ms: i64,
    /// Record a per-tick trace.
    pub trace: bool,
}

impl Default for EvalOpts {
    fn default() -> Self {
        EvalOpts { limit_ms: 21500, contact_deadline_ms: 15000, trace: false }
    }
}

impl Worker {
    pub fn new(base: &mut Sim, prefix: &Prefix) -> Result<Worker, String> {
        let mut sim = base.try_clone()?;
        sim.reset()?;
        // the prefix alone, with its keys left as they are, up to one tick before the cut
        sim.set_inputs(&prefix.events)?;
        loop {
            let s = sim.state();
            if (s.time_ms as i64) >= prefix.cut_sim as i64 - script::TICK_MS {
                break;
            }
            sim.step(1)?;
        }
        let snap = sim.capture();
        Ok(Worker { sim, snap, prefix: prefix.clone() })
    }

    /// A fresh copy of the prefix snapshot (the state one tick before the cut).
    pub fn prefix_snap(&mut self) -> Snap {
        self.sim.restore(&self.snap).expect("restore");
        self.sim.capture()
    }

    pub fn restore_prefix(&mut self) {
        self.sim.restore(&self.snap).expect("restore");
    }

    pub fn eval(&mut self, tape: &KeyTape, o: &EvalOpts, trace: Option<&mut Vec<(i64, State)>>) -> Outcome {
        let ev = self.prefix.with_tape(tape);
        self.eval_events(&ev, o, trace)
    }

    pub fn eval_events(&mut self, ev: &[Event], o: &EvalOpts, mut trace: Option<&mut Vec<(i64, State)>>) -> Outcome {
        let origin = self.prefix.origin;
        self.sim.restore(&self.snap).expect("restore");
        self.sim.set_inputs(ev).expect("inputs");
        let mut out = Outcome { contact_ms: -1, over_ms: -1, finish_ms: -1, y_max: 0.0, ..Default::default() };
        loop {
            let s = match self.sim.step(1) {
                Ok(s) => s,
                Err(_) => break,
            };
            let t = s.time_ms as i64 - origin - script::TICK_MS;
            if let Some(tr) = trace.as_deref_mut() {
                tr.push((t, s));
            }
            out.end_ms = t;
            out.cps = s.cps;
            let fl = wheel_world(&s, 0);
            let on_wall = s.wheel_contact[0] != 0
                && fl[2] < WALL_Z + WHEEL_R + 0.05
                && fl[2] > WALL_Z - 0.3
                && fl[0] > 288.0
                && fl[0] < FIN_X1
                && fl[1] < WALL_TOP + 0.5;
            if on_wall {
                if out.contact_ms < 0 {
                    out.contact_ms = t;
                    out.contact_kmh = s.speed_kmh();
                    let (_, _, f) = s.axes();
                    out.contact_yaw = (-f[2]).atan2(f[0]).to_degrees();
                    out.contact_x = s.pos[0];
                }
                out.wall_ticks += 1;
                if s.wheel_contact[1] == 0 && s.wheel_contact[2] == 0 && s.wheel_contact[3] == 0 {
                    out.stuck_ticks += 1;
                }
            }
            if t >= 12000 && s.pos[2] > 480.5 && s.pos[2] < 515.0 && s.pos[0] > 285.0 && s.pos[0] < 452.0 && s.pos[1] > out.y_max {
                out.y_max = s.pos[1];
                out.x_at_ymax = s.pos[0];
                out.t_at_ymax = t;
            }
            if t >= 12000 && s.pos[1] >= 78.5 && s.pos[2] > 476.0 && s.pos[0] > out.x_high && s.pos[0] < 452.0 {
                out.x_high = s.pos[0];
            }
            if t >= 12000 && s.pos[1] >= 79.0 && s.pos[0] > 414.0 && s.pos[0] < 450.0 && 483.5 - s.pos[2] > out.over_progress {
                out.over_progress = 483.5 - s.pos[2];
            }
            if out.over_ms < 0 && s.pos[2] < 479.0 && s.pos[1] > 76.0 && s.pos[0] > FIN_X0 && s.pos[0] < FIN_X1 {
                out.over_ms = t;
                out.over_x = s.pos[0];
            }
            if s.race_completed != 0 {
                out.finish_ms = s.finish_time_ms as i64;
                break;
            }
            if t >= o.limit_ms {
                break;
            }
            if out.contact_ms < 0 && t >= o.contact_deadline_ms {
                break;
            }
            // fell off the map or went back the wrong way: stop
            if s.pos[1] < 50.0 && t > 12000 {
                break;
            }
            // passed the corridor's end without getting over: hopeless
            if out.over_ms < 0 && s.pos[0] > FIN_X1 + 4.0 && s.pos[2] > 470.0 && t > 12000 {
                break;
            }
            // over and then back on the corridor floor (fell back): hopeless
            if t > 12000 && out.over_ms < 0 && out.y_max > 70.0 && s.pos[1] < 65.0 && s.pos[2] > 481.0 && t > out.t_at_ymax + 300 {
                break;
            }
        }
        out
    }
}

/// Run `jobs` on `threads` workers; results in job order.
pub fn run_parallel<J: Sync, R: Send + Default + Clone>(
    base: &mut Sim,
    prefix: &Prefix,
    threads: usize,
    jobs: &[J],
    f: impl Fn(&mut Worker, &J) -> R + Sync,
) -> Vec<R> {
    let mut workers: Vec<Worker> = (0..threads.max(1)).map(|_| Worker::new(base, prefix).expect("worker")).collect();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<R>> = Mutex::new(vec![R::default(); jobs.len()]);
    let done = AtomicUsize::new(0);
    let t0 = std::time::Instant::now();
    std::thread::scope(|sc| {
        for w in workers.iter_mut() {
            let next = &next;
            let results = &results;
            let f = &f;
            let done = &done;
            sc.spawn(move || loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= jobs.len() {
                    break;
                }
                let r = f(w, &jobs[i]);
                results.lock().unwrap()[i] = r;
                let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                if d % 20000 == 0 {
                    eprintln!("  {d}/{} ({:.0}/s)", jobs.len(), d as f64 / t0.elapsed().as_secs_f64());
                }
            });
        }
    });
    eprintln!("  {} evals in {:.1} s ({:.0}/s)", jobs.len(), t0.elapsed().as_secs_f64(), jobs.len() as f64 / t0.elapsed().as_secs_f64().max(1e-9));
    results.into_inner().unwrap()
}

/// xorshift64*: deterministic, dependency-free.
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo + 1).max(1) as u64)) as i64
    }
    pub fn f(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

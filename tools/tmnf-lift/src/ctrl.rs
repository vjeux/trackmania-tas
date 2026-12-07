//! Closed-loop keyboard control of the climb: the front-left wheel only
//! counts as touching "ground" while the wall's normal, in car-local x, stays
//! under sin(pi/4) = 0.7071 (FV engine/scene/scene_vehicle_car_wheels.cpp,
//! WheelAbsorbContact). During the climb the car drifts toward that limit;
//! tapping left (into the wall) holds it. This controller taps left when
//! |nlx| rises above `hi` and releases below `lo`, with a minimum key time.
use crate::bench::*;
use crate::fv::*;
use crate::script;
use crate::{die, Args};

#[derive(Clone, Copy, Debug)]
pub struct Ctrl {
    pub hi: f32,
    pub lo: f32,
    /// minimum ticks a press or a release lasts (human-ish granularity)
    pub min_ticks: u32,
    /// stop controlling (neutral) above this height
    pub stop_y: f32,
    /// 0: tap left steer; 1: release accelerate (coast); 2: press brake
    pub mode: u8,
}

pub fn nlx(s: &State) -> f32 {
    s.axes().0[2]
}

/// Run the controller from the worker's prefix snapshot (prefix keys until
/// `start_ms`, then the controller) and return the outcome plus the tape of
/// keys it pressed (race ms, steer) for scripts.
pub fn run_ctrl(w: &mut Worker, c: &Ctrl, start_ms: i64, limit_ms: i64, fixed: &[Event]) -> (Outcome, Vec<(i64, i8)>) {
    let origin = w.prefix.origin;
    let mut ev: Vec<Event> = w.prefix.events.clone();
    ev.extend(fixed.iter().copied());
    let st0 = script::sim_time(origin, start_ms);
    ev.push(Event::switch(st0, ACT_ACCELERATE, true));
    ev.push(Event::switch(st0, ACT_BRAKE, false));
    ev.push(Event::steer(st0, 0));
    ev.sort_by_key(|e| e.time_ms);
    let mut tape: Vec<(i64, i8)> = vec![(start_ms, 0)];
    let o = EvalOpts { limit_ms, contact_deadline_ms: 99999, trace: false };
    let mut cur: i8 = 0;
    let mut held = 0u32;
    let mut out = Outcome { contact_ms: -1, over_ms: -1, finish_ms: -1, ..Default::default() };
    // re-run from the prefix snapshot with incremental inputs
    w.restore_prefix();
    w.sim.set_inputs(&ev).unwrap();
    let mut t;
    loop {
        let s = match w.sim.step(1) {
            Ok(s) => s,
            Err(_) => break,
        };
        t = s.time_ms as i64 - origin - script::TICK_MS;
        score_tick(&mut out, t, &s);
        if s.race_completed != 0 || t >= o.limit_ms || (s.pos[1] < 50.0 && t > 12000) {
            break;
        }
        if t < start_ms {
            continue;
        }
        held += 1;
        let n = nlx(&s).abs();
        let mut want = cur;
        if s.pos[1] >= c.stop_y {
            want = 0;
        } else if cur == 0 && n > c.hi {
            want = -1;
        } else if cur == -1 && n < c.lo {
            want = 0;
        }
        if want != cur && held >= c.min_ticks {
            cur = want;
            held = 0;
            let ts = script::sim_time(origin, t + script::TICK_MS);
            match c.mode {
                1 => ev.push(Event::switch(ts, ACT_ACCELERATE, cur == 0)),
                2 => ev.push(Event::switch(ts, ACT_BRAKE, cur != 0)),
                _ => ev.push(Event::steer(ts, cur as i32 * STEER_FULL)),
            }
            ev.sort_by_key(|e| e.time_ms);
            w.sim.set_inputs(&ev).unwrap();
            tape.push((t + script::TICK_MS, cur));
        }
    }
    (out, tape)
}

/// The same per-tick metrics as Worker::eval_events.
pub fn score_tick(out: &mut Outcome, t: i64, s: &State) {
    out.end_ms = t;
    let fl = crate::wheel_world(s, 0);
    let on_wall = s.wheel_contact[0] != 0 && fl[2] < WALL_Z + WHEEL_R + 0.05 && fl[2] > WALL_Z - 0.3 && fl[0] > 288.0 && fl[0] < FIN_X1 && fl[1] < WALL_TOP + 0.5;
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
    }
}

pub fn cmd_ctrl(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let cut: i64 = a.num("cut", 14250);
    let prefix = Prefix::new(&canonical, &text, cut).unwrap_or_else(|e| die(&e));
    let mut w = Worker::new(&mut base, &prefix).unwrap();
    println!("hi\tlo\tmin_ticks\t{}\tpresses", Outcome::header());
    for hi in [0.66f32, 0.68, 0.69, 0.70, 0.705] {
        for lo in [0.55f32, 0.60, 0.64, 0.67] {
            if lo >= hi {
                continue;
            }
            for min_ticks in [1u32, 2, 3, 5, 8] {
                let c = Ctrl { hi, lo, min_ticks, stop_y: a.num("stop-y", 79.0), mode: a.num("mode", 0u8) };
                let (o, tape) = run_ctrl(&mut w, &c, cut, a.num("limit-ms", 21500), &[]);
                let presses = tape.iter().filter(|(_, s)| *s != 0).count();
                println!("{hi}\t{lo}\t{min_ticks}\t{}\t{presses}", o.row());
            }
        }
    }
}

//! Probes: from a base script's state at a cut, replace the inputs with a
//! simple continuation (constant analog steer, or keyboard tapping) and score
//! the climb. For learning what the climb needs.
use crate::bench::*;
use crate::fv::*;
use crate::script;
use crate::{die, Args};

/// Build the continuation events from `cut` to `until` (race ms), then hand
/// back to the base script's own inputs after `until` (if any).
pub fn continuation(spec: &str, origin: i64, cut: i64, until: i64) -> Result<Vec<Event>, String> {
    let p: Vec<&str> = spec.split(':').collect();
    let mut ev = Vec::new();
    let st = |t: i64| script::sim_time(origin, t);
    ev.push(Event::switch(st(cut), ACT_ACCELERATE, true));
    ev.push(Event::switch(st(cut), ACT_BRAKE, false));
    match p[0] {
        "const" => {
            let v: i32 = p.get(1).ok_or("const:<analog>")?.parse().map_err(|_| "analog")?;
            ev.push(Event::steer(st(cut), v));
        }
        "pwm" => {
            // pwm:<L|R>:<on ticks>:<period ticks>[:phase]
            let dir: i32 = if p.get(1) == Some(&"L") { -1 } else { 1 };
            let on: i64 = p.get(2).ok_or("pwm:L:on:period")?.parse().map_err(|_| "on")?;
            let period: i64 = p.get(3).ok_or("pwm:L:on:period")?.parse().map_err(|_| "period")?;
            let phase: i64 = p.get(4).map(|s| s.parse().unwrap_or(0)).unwrap_or(0);
            let mut t = cut;
            let mut k = 0i64;
            while t < until {
                let pos = (k + phase).rem_euclid(period);
                let v = if pos < on { dir * STEER_FULL } else { 0 };
                ev.push(Event::steer(st(t), v));
                t += script::TICK_MS;
                k += 1;
            }
        }
        "kb" => {
            // kb:<steer -1|0|1>[:brake 0|1]
            let s: i32 = p.get(1).ok_or("kb:<steer>")?.parse().map_err(|_| "steer")?;
            let b = p.get(2).map(|v| *v == "1").unwrap_or(false);
            ev.push(Event::steer(st(cut), s * STEER_FULL));
            ev.push(Event::switch(st(cut), ACT_BRAKE, b));
        }
        _ => return Err(format!("unknown continuation '{spec}'")),
    }
    Ok(ev)
}

/// Response map: from a base script's state at `cut`, hold a constant analog
/// steer for N ticks (accelerate, no brake) and report the vertical
/// acceleration, the yaw-cone drift (|nlx| rate) and the grip.
pub fn cmd_response(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let ticks: usize = a.num("ticks", 20);
    println!("cut\tsteer\tvy0\tvy_end\tavg_ay\tnlx0\tnlx_end\tdnlx_per_s\tfl_contact\tfl_slide\tkmh_end");
    for cut in a.req("cuts").split(',').map(|s| s.parse::<i64>().unwrap()) {
        let prefix = Prefix::new(&canonical, &text, cut).unwrap_or_else(|e| die(&e));
        let mut w = Worker::new(&mut base, &prefix).unwrap();
        for (sv, acc, brk) in a.req("steers").split(',').map(|s| { let p: Vec<&str> = s.split('/').collect(); (p[0].parse::<f64>().unwrap(), p.get(1).map(|v| *v != "0").unwrap_or(true), p.get(2).map(|v| *v == "1").unwrap_or(false)) }) {
            let mut ev = prefix.events.clone();
            let st = script::sim_time(prefix.origin, cut);
            ev.push(Event::switch(st, ACT_ACCELERATE, acc));
            ev.push(Event::switch(st, ACT_BRAKE, brk));
            ev.push(Event::steer(st, (sv * 65536.0).round() as i32));
            ev.sort_by_key(|e| e.time_ms);
            w.restore_prefix();
            w.sim.set_inputs(&ev).unwrap();
            let s0 = w.sim.step(1).unwrap();
            let (mut c, mut sl) = (0, 0);
            let mut last = s0;
            for _ in 1..ticks {
                last = w.sim.step(1).unwrap();
                c += last.wheel_contact[0] as u32;
                sl += last.wheel_sliding[0] as u32;
            }
            let n0 = s0.axes().0[2].abs();
            let n1 = last.axes().0[2].abs();
            let dt = (ticks - 1) as f32 * 0.01;
            println!(
                "{cut}\t{sv:+.3}/{}/{}\t{:.2}\t{:.2}\t{:.2}\t{:.3}\t{:.3}\t{:+.3}\t{}\t{}\t{:.1}",
                acc as u8, brk as u8, s0.vel[1], last.vel[1], (last.vel[1] - s0.vel[1]) / dt, n0, n1, (n1 - n0) / dt, c, sl, last.speed_kmh()
            );
        }
    }
}

pub fn cmd_probe(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let cut: i64 = a.num("cut", 14250);
    let until: i64 = a.num("until", 30000);
    let prefix = Prefix::new(&canonical, &text, cut).unwrap_or_else(|e| die(&e));
    let full = script::build_events(&canonical, &script::parse(&text).unwrap());
    let mut w = Worker::new(&mut base, &prefix).unwrap();
    let opts = EvalOpts { limit_ms: a.num("limit-ms", 21500), contact_deadline_ms: 99999, trace: false };
    println!("spec\t{}", Outcome::header());
    for spec in a.req("specs").split(',') {
        let mut ev: Vec<Event> = prefix.events.clone();
        if spec == "base" {
            ev = full.clone();
        } else {
            ev.extend(continuation(spec, prefix.origin, cut, until).unwrap_or_else(|e| die(&e)));
            let until_sim = script::sim_time(prefix.origin, until);
            ev.extend(full.iter().copied().filter(|e| e.time_ms >= until_sim && !e.is_structural()));
        }
        ev.sort_by_key(|e| e.time_ms);
        let o = w.eval_events(&ev, &opts, None);
        println!("{spec}\t{}", o.row());
    }
}

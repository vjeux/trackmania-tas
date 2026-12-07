//! What a wall climb needs. Thousands of attempts around two working runs
//! (igntuL's analog TAS, the keyboard climb from pablogd's line) with their
//! inputs disturbed; each attempt is released (accelerate only, no brake, no
//! steer) at every tick its front-left wheel is on the wall, and the car's
//! state at the wall contact and at each release is logged next to what
//! happened. `study-report` turns the logs into success rates and rules.
use crate::bench::*;
use crate::ctrl::score_tick;
use crate::fv::*;
use crate::human_prog::HProg;
use crate::script;
use crate::{die, Args};
use std::io::Write;

#[derive(Clone)]
pub(crate) struct Attempt {
    pub id: usize,
    pub family: &'static str,
    pub desc: String,
    pub events: Vec<Event>,
}

/// Angle between the car's nose and the wall surface, in degrees: 90 = nose straight
/// into the wall, 0 = parallel. The engine takes a wall contact on a wheel only while
/// this is above 45 (|car x . wall normal| < sin 45).
pub fn wall_angle(s: &State) -> f32 {
    let (x, _, _) = s.axes();
    x[2].abs().min(1.0).acos().to_degrees()
}

fn gauss(r: &mut Rng) -> f64 {
    let u1 = r.f().max(1e-12);
    let u2 = r.f();
    (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
}

fn round10(v: f64) -> i32 {
    ((v / 10.0).round() * 10.0) as i32
}

/// Disturb a run's inputs after `pivot` (sim ms): shift everything, scale and offset the
/// analog steering, jitter every input time, move the brake presses and releases.
fn perturb_tas(base: &[Event], pivot: i32, steer_from: i32, r: &mut Rng) -> (Vec<Event>, String) {
    // tiny 40 %, small 30 %, medium 20 %, large 10 %
    let u = r.f();
    let level = if u < 0.4 { 0 } else if u < 0.7 { 1 } else if u < 0.9 { 2 } else { 3 };
    let k = [0.4, 1.0, 2.5, 5.0][level as usize];
    let use_shift = r.f() < 0.6;
    let use_gain = r.f() < 0.5;
    let use_off = r.f() < 0.5;
    let use_jit = r.f() < 0.5;
    let use_brk = r.f() < 0.6;
    let shift = if use_shift { gauss(r) * 10.0 * k } else { 0.0 };
    let gain = if use_gain { 1.0 + gauss(r) * 0.03 * k } else { 1.0 };
    let off = if use_off { gauss(r) * 0.02 * k * 65536.0 } else { 0.0 };
    let jit = if use_jit { 4.0 * k } else { 0.0 };
    let brk = if use_brk { 12.0 * k } else { 0.0 };
    let mut out = Vec::with_capacity(base.len());
    for e in base {
        let mut e = *e;
        if e.time_ms >= pivot && !e.is_structural() {
            let mut t = e.time_ms as f64 + shift;
            if jit > 0.0 {
                t += gauss(r) * jit;
            }
            if e.action == ACT_BRAKE && brk > 0.0 {
                t += gauss(r) * brk;
            }
            e.time_ms = round10(t).max(pivot);
            if e.action == ACT_STEER && e.kind == KIND_ANALOG && e.time_ms >= steer_from {
                e.analog = ((e.analog as f64) * gain + off).round().clamp(-65536.0, 65536.0) as i32;
            }
        }
        out.push(e);
    }
    out.sort_by_key(|e| e.time_ms);
    let desc = format!("lvl{level} shift{shift:.0} gain{gain:.3} off{:.3} jit{jit:.0} brk{brk:.0}", off / 65536.0);
    (out, desc)
}

#[derive(Default, Clone, Copy)]
struct Feat {
    t: i64,
    x: f32,
    y: f32,
    z: f32,
    kmh: f32,
    vy: f32,
    angle: f32,
    dangle: f32,
    lx: f32,
    ly: f32,
    lz: f32,
    fl_slip: u8,
    wheels: u8,
    approach: f32,
    brake: f32,
    steer: f32,
}

fn feat(s: &State, prev: &State, t: i64) -> Feat {
    let a = wall_angle(s);
    let a0 = wall_angle(prev);
    let wheels = (s.wheel_contact[0] as u8) | ((s.wheel_contact[1] as u8) << 1) | ((s.wheel_contact[2] as u8) << 2) | ((s.wheel_contact[3] as u8) << 3);
    Feat {
        t,
        x: s.pos[0],
        y: s.pos[1],
        z: s.pos[2],
        kmh: s.speed_kmh(),
        vy: s.vel[1],
        angle: a,
        dangle: (a - a0) / 0.01,
        lx: s.local_speed[0] * 3.6,
        ly: s.local_speed[1] * 3.6,
        lz: s.local_speed[2] * 3.6,
        fl_slip: s.wheel_sliding[0],
        wheels,
        // direction of travel against the wall: 90 = straight in, 0 = along it
        approach: (-s.vel[2]).atan2(s.vel[0].abs()).to_degrees(),
        brake: s.brake,
        steer: s.steering,
    }
}

const FEAT_HEADER: &str = "t\tx\ty\tz\tkmh\tvy\tangle\tdangle\tlx\tly\tlz\tfl_slip\twheels\tapproach\tbrake\tsteer";

fn feat_row(f: &Feat) -> String {
    format!(
        "{}\t{:.2}\t{:.3}\t{:.3}\t{:.1}\t{:.2}\t{:.2}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{}\t{}\t{:.1}\t{:.2}\t{:.2}",
        f.t, f.x, f.y, f.z, f.kmh, f.vy, f.angle, f.dangle, f.lx, f.ly, f.lz, f.fl_slip, f.wheels, f.approach, f.brake, f.steer
    )
}

fn fl_on_wall(s: &State) -> bool {
    let fl = crate::wheel_world(s, 0);
    s.wheel_contact[0] != 0 && fl[2] < WALL_Z + WHEEL_R + 0.05 && fl[2] > WALL_Z - 0.3 && fl[0] > 288.0 && fl[0] < FIN_X1 && fl[1] < WALL_TOP + 0.5
}

#[derive(Default, Clone)]
struct AttemptResult {
    contact: Option<Feat>,
    own: Outcome,
    releases: Vec<(Feat, Outcome)>,
}

fn run_attempt(w: &mut Worker, a: &Attempt, scan_ms: i64, step_ms: i64, roll_ms: i64, limit_ms: i64) -> AttemptResult {
    let origin = w.prefix.origin;
    w.restore_prefix();
    w.sim.set_inputs(&a.events).unwrap();
    let mut own = Outcome { contact_ms: -1, over_ms: -1, finish_ms: -1, ..Default::default() };
    let mut res = AttemptResult { contact: None, own, releases: Vec::new() };
    let mut prev: Option<State> = None;
    loop {
        let s = match w.sim.step(1) {
            Ok(s) => s,
            Err(_) => break,
        };
        let t = s.time_ms as i64 - origin - script::TICK_MS;
        score_tick(&mut own, t, &s);
        let p = prev.unwrap_or(s);
        prev = Some(s);
        if res.contact.is_none() && own.contact_ms >= 0 {
            res.contact = Some(feat(&s, &p, t));
        }
        if s.race_completed != 0 || t >= limit_ms || (t > 12000 && s.pos[1] < 55.0) {
            break;
        }
        if res.contact.is_none() {
            if t > 15500 {
                break;
            }
            continue;
        }
        let since = t - own.contact_ms;
        if since > scan_ms || since % step_ms != 0 || !fl_on_wall(&s) {
            continue;
        }
        // release here: the attempt's inputs before t, then accelerate only
        let snap = w.sim.capture();
        let rt = script::sim_time(origin, t);
        let mut ev: Vec<Event> = a.events.iter().copied().filter(|e| e.time_ms < rt || e.is_structural()).collect();
        ev.push(Event::switch(rt, ACT_ACCELERATE, true));
        ev.push(Event::switch(rt, ACT_BRAKE, false));
        ev.push(Event::steer(rt, 0));
        ev.sort_by_key(|e| e.time_ms);
        w.sim.set_inputs(&ev).unwrap();
        let mut o = own;
        for _ in 0..(roll_ms / script::TICK_MS) {
            let s2 = match w.sim.step(1) {
                Ok(s) => s,
                Err(_) => break,
            };
            let t2 = s2.time_ms as i64 - origin - script::TICK_MS;
            score_tick(&mut o, t2, &s2);
            if s2.race_completed != 0 || (o.y_max > 66.0 && s2.pos[1] < 64.6 && t2 > o.t_at_ymax + 200) || (t2 > t + 600 && o.y_max < 65.5 && s2.wheel_contact[0] == 0) {
                break;
            }
        }
        res.releases.push((feat(&s, &p, t), o));
        w.sim.restore(&snap).unwrap();
        w.sim.set_inputs(&a.events).unwrap();
    }
    res.own = own;
    res
}

pub fn cmd_study(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let origin = script::origin_ms(&canonical);
    let family = a.req("family"); // tas | kbd
    let n: usize = a.num("n", 1000);
    let threads: usize = a.num("threads", 38);
    let mut r = Rng(a.num("seed", 1u64) | 1);
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let cut: i64 = a.num("cut", if family == "tas" { 12400 } else { 12500 });
    let prefix = Prefix::new(&canonical, &text, cut).unwrap_or_else(|e| die(&e));
    let attempts = make_attempts(a, family, n, &mut r, &prefix, &canonical, origin, &text, cut);
    let (scan_ms, step_ms, roll_ms, limit_ms) = (a.num("scan-ms", 1800i64), a.num("step-ms", 20i64), a.num("roll-ms", 4500i64), a.num("limit-ms", 21000i64));
    study_run(a, &mut base, &prefix, threads, attempts, scan_ms, step_ms, roll_ms, limit_ms);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_attempts(a: &Args, family: &str, n: usize, r: &mut Rng, prefix: &Prefix, canonical: &[Event], origin: i64, text: &str, cut: i64) -> Vec<Attempt> {
    let mut attempts = Vec::with_capacity(n + 1);
    let mut r = r;
    match family {
        "tas" => {
            let ev = script::build_events(&canonical, &script::parse(&text).unwrap());
            attempts.push(Attempt { id: 0, family: "tas", desc: "unperturbed".into(), events: ev.clone() });
            let pivot = script::sim_time(origin, a.num("pivot", 12500));
            let steer_from = script::sim_time(origin, a.num("steer-from", 12800));
            for i in 1..=n {
                let (e, d) = perturb_tas(&ev, pivot, steer_from, &mut r);
                attempts.push(Attempt { id: i, family: "tas", desc: d, events: e });
            }
        }
        "kbd" => {
            let p = HProg::parse(a.get("prog").unwrap_or("360,970,820,1470,150,0,0,2140"));
            let nev = p.events(prefix.keys).len();
            let len_ticks = ((a.num("limit-ms", 21000i64) - cut) / script::TICK_MS) as usize;
            attempts.push(Attempt { id: 0, family: "kbd", desc: "unperturbed".into(), events: prefix.with_tape(&p.tape(cut, prefix.keys, &[], len_ticks)) });
            let sigmas = [5.0, 10.0, 20.0, 40.0, 80.0];
            for i in 1..=n {
                let sigma = sigmas[i % sigmas.len()];
                let shifts: Vec<i64> = (0..nev).map(|_| round10(gauss(&mut r) * sigma) as i64).collect();
                let d = format!("sigma{sigma:.0} shifts {:?}", shifts);
                attempts.push(Attempt { id: i, family: "kbd", desc: d, events: prefix.with_tape(&p.tape(cut, prefix.keys, &shifts, len_ticks)) });
            }
        }
        "kbdrand" => {
            let len_ticks = ((a.num("limit-ms", 21000i64) - cut) / script::TICK_MS) as usize;
            for i in 0..n {
                let t_left = r.range(20, 60) * 10;
                let left_ms = r.range(20, 120) * 10;
                let t_brake = t_left + r.range(10, 90) * 10;
                let t_right = t_left + left_ms + r.range(0, 40) * 10;
                let right_ms = r.range(0, 40) * 10;
                let t_release = t_brake.max(t_right + right_ms) + r.range(0, 150) * 10;
                let p = HProg { t_left, left_ms, t_brake, t_right, right_ms, t_left2: 0, left2_ms: 0, t_release };
                attempts.push(Attempt { id: i, family: "kbdrand", desc: p.row(), events: prefix.with_tape(&p.tape(cut, prefix.keys, &[], len_ticks)) });
            }
        }
        _ => die("--family tas|kbd|kbdrand"),
    }
    attempts
}

#[allow(clippy::too_many_arguments)]
fn study_run(a: &Args, base: &mut Sim, prefix: &Prefix, threads: usize, attempts: Vec<Attempt>, scan_ms: i64, step_ms: i64, roll_ms: i64, limit_ms: i64) {
    let out = a.req("out");
    let results = run_parallel(base, prefix, threads, &attempts, |w, at| run_attempt(w, at, scan_ms, step_ms, roll_ms, limit_ms));
    let mut fa = std::io::BufWriter::new(std::fs::File::create(format!("{out}.attempts.tsv")).unwrap());
    let mut fr = std::io::BufWriter::new(std::fs::File::create(format!("{out}.releases.tsv")).unwrap());
    let ch: Vec<String> = FEAT_HEADER.split('\t').map(|h| format!("c_{h}")).collect();
    writeln!(fa, "id\tfamily\t{}\t{}\tbest_rel_y\tn_rel\tn_lift\tn_top\tn_over\tdesc", ch.join("\t"), Outcome::header()).unwrap();
    writeln!(fr, "id\tfamily\tsince_contact\t{FEAT_HEADER}\ty_max\tx_at_ymax\tover_ms\tfinish_ms").unwrap();
    for (at, res) in attempts.iter().zip(results.iter()) {
        let c = res.contact.unwrap_or_default();
        let best = res.releases.iter().map(|(_, o)| o.y_max).fold(0.0f32, f32::max);
        let n_lift = res.releases.iter().filter(|(_, o)| o.y_max >= 70.0).count();
        let n_top = res.releases.iter().filter(|(_, o)| o.y_max >= 79.0).count();
        let n_over = res.releases.iter().filter(|(_, o)| o.over_ms >= 0).count();
        writeln!(fa, "{}\t{}\t{}\t{}\t{:.2}\t{}\t{}\t{}\t{}\t{}", at.id, at.family, if res.contact.is_some() { feat_row(&c) } else { vec!["-1"; 16].join("\t") }, res.own.row(), best, res.releases.len(), n_lift, n_top, n_over, at.desc).unwrap();
        for (f, o) in &res.releases {
            writeln!(fr, "{}\t{}\t{}\t{}\t{:.2}\t{:.1}\t{}\t{}", at.id, at.family, f.t - res.own.contact_ms, feat_row(f), o.y_max, o.x_at_ymax, o.over_ms, o.finish_ms).unwrap();
        }
    }
    let with_contact = results.iter().filter(|r| r.contact.is_some()).count();
    let climbable = results.iter().filter(|r| r.releases.iter().any(|(_, o)| o.y_max >= 70.0)).count();
    let own_lift = results.iter().filter(|r| r.own.y_max >= 70.0).count();
    let rel_total: usize = results.iter().map(|r| r.releases.len()).sum();
    let rel_lift: usize = results.iter().map(|r| r.releases.iter().filter(|(_, o)| o.y_max >= 70.0).count()).sum();
    eprintln!("{} attempts: wall contact {with_contact}, own inputs lift {own_lift}, some release lifts {climbable}; releases {rel_total}, lifting {rel_lift}", attempts.len());
}

/// Run each attempt's own inputs through the coach and compare its verdict with
/// what actually happened.
pub fn cmd_coach_eval(a: &Args) {
    use crate::coach::{Coach, Verdict};
    use std::collections::BTreeMap;
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let origin = script::origin_ms(&canonical);
    let family = a.req("family");
    let n: usize = a.num("n", 1000);
    let threads: usize = a.num("threads", 38);
    let mut r = Rng(a.num("seed", 1u64) | 1);
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let cut: i64 = a.num("cut", if family == "tas" { 12400 } else { 12500 });
    let prefix = Prefix::new(&canonical, &text, cut).unwrap_or_else(|e| die(&e));
    let attempts = make_attempts(a, family, n, &mut r, &prefix, &canonical, origin, &text, cut);
    let limit_ms: i64 = a.num("limit-ms", 21000);
    let res = run_parallel(&mut base, &prefix, threads, &attempts, |w, at| {
        let origin = w.prefix.origin;
        w.restore_prefix();
        w.sim.set_inputs(&at.events).unwrap();
        let mut coach = Coach::default();
        let mut o = Outcome { contact_ms: -1, over_ms: -1, finish_ms: -1, ..Default::default() };
        loop {
            let s = match w.sim.step(1) {
                Ok(s) => s,
                Err(_) => break,
            };
            let t = s.time_ms as i64 - origin - script::TICK_MS;
            score_tick(&mut o, t, &s);
            coach.step(&s, t);
            if s.race_completed != 0 || t >= limit_ms || (t > 12000 && s.pos[1] < 55.0) || (coach.phase == crate::coach::Phase::Done && t > 12000 && o.over_ms < 0 && s.pos[1] < 64.6) {
                break;
            }
            if o.contact_ms < 0 && t > 15500 {
                break;
            }
        }
        (Some(coach.verdict()), o, coach.message())
    });
    let class = |o: &Outcome| -> usize {
        if o.over_ms >= 0 {
            3
        } else if o.y_max >= 79.0 {
            2
        } else if o.y_max >= 70.0 {
            1
        } else {
            0
        }
    };
    let mut table: BTreeMap<Verdict, [usize; 4]> = BTreeMap::new();
    let mut examples: BTreeMap<Verdict, String> = BTreeMap::new();
    for (v, o, m) in &res {
        table.entry(v.unwrap()).or_insert([0; 4])[class(o)] += 1;
        examples.entry(v.unwrap()).or_insert_with(|| m.clone());
    }
    println!("{} attempts ({family}): verdict x what happened (no lift < 70 m | lift 70-79 | top >= 79 | over)", res.len());
    for (v, c) in &table {
        println!("{:>8} {:>8} {:>8} {:>8}   {}   e.g. \"{}\"", c[0], c[1], c[2], c[3], v.name(), examples[v]);
    }
}

//! Experiment A: the keyboard approach from the checkpoint into the wall.
//! A program is a handful of key windows after the cut (race clock):
//! an optional right steer, a left steer, a brake press, an optional
//! accelerate release; outside them the car holds accelerate only.
use crate::bench::*;
use crate::fv::*;
use crate::script::{self, KeyTape};
use crate::{die, Args};
use std::io::Write;

#[derive(Clone, Copy, Debug, Default)]
pub struct Approach {
    pub r0: i64,
    pub rd: i64,
    pub l0: i64,
    pub ld: i64,
    pub b0: i64,
    pub bd: i64,
    pub a0: i64,
    pub ad: i64,
}

impl Approach {
    pub fn header() -> &'static str {
        "r0\trd\tl0\tld\tb0\tbd\ta0\tad"
    }
    pub fn row(&self) -> String {
        format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", self.r0, self.rd, self.l0, self.ld, self.b0, self.bd, self.a0, self.ad)
    }
    fn within(t: i64, start: i64, ticks: i64) -> bool {
        ticks > 0 && t >= start && t < start + ticks * script::TICK_MS
    }
    pub fn tape(&self, t0: i64, len_ticks: usize) -> KeyTape {
        let mut ticks = Vec::with_capacity(len_ticks);
        for i in 0..len_ticks as i64 {
            let t = i * script::TICK_MS;
            let left = Self::within(t, self.l0, self.ld);
            let right = Self::within(t, self.r0, self.rd);
            let steer = if left { -1 } else if right { 1 } else { 0 };
            let brake = Self::within(t, self.b0, self.bd);
            let acc = !Self::within(t, self.a0, self.ad);
            ticks.push((acc, brake, steer));
        }
        KeyTape { start_ms: t0, ticks }
    }
    pub fn random(r: &mut Rng) -> Approach {
        let rd = if r.f() < 0.5 { 0 } else { r.range(1, 60) };
        let bd = if r.f() < 0.15 { 0 } else { r.range(1, 150) };
        let ad = if r.f() < 0.7 { 0 } else { r.range(1, 100) };
        Approach {
            r0: r.range(0, 60) * 10,
            rd,
            l0: r.range(0, 90) * 10,
            ld: r.range(1, 120),
            b0: r.range(0, 90) * 10,
            bd,
            a0: r.range(0, 90) * 10,
            ad,
        }
    }
}

pub fn load_prefix(a: &Args, sim: &Sim) -> Prefix {
    let text = std::fs::read_to_string(a.req("prefix-script")).unwrap_or_else(|e| die(&e.to_string()));
    let cut: i64 = a.num("cut", 12500);
    Prefix::new(&sim.canonical(), &text, cut).unwrap_or_else(|e| die(&e))
}

pub fn summarize(outs: &[Outcome]) {
    let n = outs.len().max(1) as f64;
    let c = |f: &dyn Fn(&Outcome) -> bool| outs.iter().filter(|o| f(o)).count();
    let contact = c(&|o| o.contact_ms >= 0);
    let stuck = c(&|o| o.stuck_ticks >= 20);
    let y66 = c(&|o| o.y_max >= 66.0);
    let y72 = c(&|o| o.y_max >= 72.0);
    let y80 = c(&|o| o.y_max >= 80.0);
    let over = c(&|o| o.over_ms >= 0);
    let fin = c(&|o| o.finish_ms >= 0);
    println!(
        "n={} contact {:.2}%  stuck>=20t {:.2}%  y>=66 {:.2}%  y>=72 {:.2}%  y>=80 {:.2}%  over {:.3}%  finish {:.3}%",
        outs.len(),
        100.0 * contact as f64 / n,
        100.0 * stuck as f64 / n,
        100.0 * y66 as f64 / n,
        100.0 * y72 as f64 / n,
        100.0 * y80 as f64 / n,
        100.0 * over as f64 / n,
        100.0 * fin as f64 / n
    );
}

/// The baseline clip's keyboard shape: left, brake joins, counter-steer right
/// while braking, release, then accelerate only (neutral steering) to climb.
#[derive(Clone, Copy, Debug, Default)]
pub struct Phases {
    /// press left (ms after the cut)
    pub t_left: i64,
    /// brake on / off
    pub t_brake: i64,
    pub t_brake_off: i64,
    /// left -> right switch, then right released
    pub t_right: i64,
    pub t_right_off: i64,
}

impl Phases {
    pub fn header() -> &'static str {
        "t_left\tt_brake\tt_brake_off\tt_right\tt_right_off"
    }
    pub fn row(&self) -> String {
        format!("{}\t{}\t{}\t{}\t{}", self.t_left, self.t_brake, self.t_brake_off, self.t_right, self.t_right_off)
    }
    pub fn tape(&self, t0: i64, len_ticks: usize, keys0: (bool, bool, i8)) -> KeyTape {
        let mut ticks = Vec::with_capacity(len_ticks);
        for i in 0..len_ticks as i64 {
            let t = i * script::TICK_MS;
            let steer: i8 = if t < self.t_left {
                keys0.2
            } else if t < self.t_right {
                -1
            } else if t < self.t_right_off {
                1
            } else {
                0
            };
            let brake = t >= self.t_brake && t < self.t_brake_off;
            ticks.push((true, brake, steer));
        }
        KeyTape { start_ms: t0, ticks }
    }
    pub fn random(r: &mut Rng) -> Phases {
        let t_left = r.range(0, 90) * 10;
        let t_right = t_left + r.range(1, 150) * 10;
        let t_right_off = t_right + r.range(0, 80) * 10;
        let t_brake = r.range(0, 150) * 10;
        let t_brake_off = t_brake + r.range(0, 250) * 10;
        Phases { t_left, t_brake, t_brake_off, t_right, t_right_off }
    }
}

pub fn cmd_sweep_phases(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let prefix = load_prefix(a, &base);
    let n: usize = a.num("n", 20000);
    let threads: usize = a.num("threads", 38);
    let mut rng = Rng(a.num("seed", 1u64) | 1);
    let len_ticks: usize = a.num("tape-ticks", 950);
    let jobs: Vec<Phases> = (0..n).map(|_| Phases::random(&mut rng)).collect();
    let opts = EvalOpts { limit_ms: a.num("limit-ms", 21500), contact_deadline_ms: a.num("contact-deadline", 15500), trace: false };
    let t0 = prefix.cut_user_ms;
    let keys0 = prefix.keys;
    eprintln!("prefix keys at cut {:?}; {} jobs on {} threads", prefix.keys, n, threads);
    let outs = run_parallel(&mut base, &prefix, threads, &jobs, |w, j| w.eval(&j.tape(t0, len_ticks, keys0), &opts, None));
    let mut f = std::io::BufWriter::new(std::fs::File::create(a.req("out")).unwrap());
    writeln!(f, "{}\t{}", Phases::header(), Outcome::header()).unwrap();
    for (j, o) in jobs.iter().zip(outs.iter()) {
        writeln!(f, "{}\t{}", j.row(), o.row()).unwrap();
    }
    summarize(&outs);
    let mut best: Vec<(&Phases, &Outcome)> = jobs.iter().zip(outs.iter()).collect();
    best.sort_by(|x, y| {
        let kx = (x.1.finish_ms < 0, x.1.finish_ms, x.1.over_ms < 0, -(x.1.y_max * 100.0) as i64);
        let ky = (y.1.finish_ms < 0, y.1.finish_ms, y.1.over_ms < 0, -(y.1.y_max * 100.0) as i64);
        kx.cmp(&ky)
    });
    println!("{}\t{}", Phases::header(), Outcome::header());
    for (j, o) in best.iter().take(20) {
        println!("{}\t{}", j.row(), o.row());
    }
}

pub fn cmd_sweep_approach(a: &Args) {
    let map = a.req("map");
    let horizon: u32 = 30000;
    let mut base = Sim::open(&a.packs(), map, horizon, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let prefix = load_prefix(a, &base);
    let n: usize = a.num("n", 20000);
    let threads: usize = a.num("threads", 38);
    let mut rng = Rng(a.num("seed", 1u64) | 1);
    let len_ticks: usize = a.num("tape-ticks", 950);
    let jobs: Vec<Approach> = (0..n).map(|_| Approach::random(&mut rng)).collect();
    let opts = EvalOpts { limit_ms: a.num("limit-ms", 21500), contact_deadline_ms: a.num("contact-deadline", 15500), trace: false };
    let t0 = prefix.cut_user_ms;
    eprintln!("prefix keys at cut {:?}; {} jobs on {} threads", prefix.keys, n, threads);
    let outs = run_parallel(&mut base, &prefix, threads, &jobs, |w, j| w.eval(&j.tape(t0, len_ticks), &opts, None));
    let mut f = std::io::BufWriter::new(std::fs::File::create(a.req("out")).unwrap());
    writeln!(f, "{}\t{}", Approach::header(), Outcome::header()).unwrap();
    for (j, o) in jobs.iter().zip(outs.iter()) {
        writeln!(f, "{}\t{}", j.row(), o.row()).unwrap();
    }
    summarize(&outs);
    let mut best: Vec<(&Approach, &Outcome)> = jobs.iter().zip(outs.iter()).collect();
    best.sort_by(|x, y| {
        let kx = (x.1.finish_ms < 0, x.1.finish_ms, x.1.over_ms < 0, -(x.1.y_max * 100.0) as i64);
        let ky = (y.1.finish_ms < 0, y.1.finish_ms, y.1.over_ms < 0, -(y.1.y_max * 100.0) as i64);
        kx.cmp(&ky)
    });
    println!("{}\t{}", Approach::header(), Outcome::header());
    for (j, o) in best.iter().take(15) {
        println!("{}\t{}", j.row(), o.row());
    }
}

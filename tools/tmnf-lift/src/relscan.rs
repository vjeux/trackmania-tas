//! Release scans. A keyboard approach program (left, brake, counter-steer
//! right) is simulated once; at every tick of the slide after the wall
//! contact the state is snapshotted and "released" — brake off, steering
//! neutral, accelerate only — and the climb that follows is measured. The
//! best release per program, and which programs have any climbing release.
use crate::bench::*;
use crate::ctrl::score_tick;
use crate::fv::*;
use crate::script::{self, KeyTape};
use crate::{die, Args};
use std::io::Write;

#[derive(Clone, Copy, Debug, Default)]
pub struct Prog {
    pub t_left: i64,
    pub left_ms: i64,
    pub t_brake: i64,
    pub t_right: i64,
    pub right_ms: i64,
    /// second left tap during the slide (0 = none)
    pub t_left2: i64,
    pub left2_ms: i64,
    /// an early brake tap to shed speed before the turn (0 ms = none)
    pub t_tap: i64,
    pub tap_ms: i64,
    /// brake let go during the slide (0 ms = none)
    pub t_bgap: i64,
    pub bgap_ms: i64,
    /// accelerate let go (0 ms = none)
    pub t_coast: i64,
    pub coast_ms: i64,
}

impl Prog {
    pub fn from_nums(n: &[i64]) -> Prog {
        let g = |i: usize| n.get(i).copied().unwrap_or(0);
        Prog { t_left: g(0), left_ms: g(1), t_brake: g(2), t_right: g(3), right_ms: g(4), t_left2: g(5), left2_ms: g(6), t_tap: g(7), tap_ms: g(8), t_bgap: g(9), bgap_ms: g(10), t_coast: g(11), coast_ms: g(12) }
    }
    pub fn header() -> &'static str {
        "t_left\tleft_ms\tt_brake\tt_right\tright_ms\tt_left2\tleft2_ms\tt_tap\ttap_ms\tt_bgap\tbgap_ms\tt_coast\tcoast_ms"
    }
    pub fn row(&self) -> String {
        format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", self.t_left, self.left_ms, self.t_brake, self.t_right, self.right_ms, self.t_left2, self.left2_ms, self.t_tap, self.tap_ms, self.t_bgap, self.bgap_ms, self.t_coast, self.coast_ms)
    }
    /// keys at tick i (ms after the cut), brake held from t_brake on (until the release)
    pub fn keys(&self, t: i64, keys0: (bool, bool, i8)) -> (bool, bool, i8) {
        let steer = if t >= self.t_left2 && self.left2_ms > 0 && t < self.t_left2 + self.left2_ms {
            -1
        } else if t >= self.t_right && t < self.t_right + self.right_ms {
            1
        } else if t >= self.t_left && t < self.t_left + self.left_ms {
            -1
        } else if t < self.t_left {
            keys0.2
        } else {
            0
        };
        let tap = self.tap_ms > 0 && t >= self.t_tap && t < self.t_tap + self.tap_ms;
        let gap = self.bgap_ms > 0 && t >= self.t_bgap && t < self.t_bgap + self.bgap_ms;
        let coast = self.coast_ms > 0 && t >= self.t_coast && t < self.t_coast + self.coast_ms;
        (!coast, (t >= self.t_brake && !gap) || tap, steer)
    }
    pub fn random_in(r: &mut Rng, tl0: i64, tl1: i64) -> Prog {
        let t_left = r.range(tl0 / 10, tl1 / 10) * 10;
        let left_ms = r.range(2, 120) * 10;
        let t_brake = r.range(0, 140) * 10;
        let t_right = t_left + r.range(5, 200) * 10;
        let right_ms = if r.f() < 0.25 { 0 } else { r.range(1, 60) * 10 };
        let (t_left2, left2_ms) = if r.f() < 0.6 { (0, 0) } else { (t_right + right_ms + r.range(0, 60) * 10, r.range(1, 30) * 10) };
        let (t_tap, tap_ms) = if r.f() < 0.5 { (0, 0) } else { (r.range(0, 80) * 10, r.range(1, 30) * 10) };
        let t_brake = t_brake.max(t_left);
        Prog { t_left, left_ms, t_brake, t_right, right_ms, t_left2, left2_ms, t_tap, tap_ms, ..Default::default() }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ScanResult {
    pub contact_ms: i64,
    pub best_release_ms: i64,
    pub best: Outcome,
    pub releases_climbing: u32,
    pub releases_top: u32,
    pub releases_over: u32,
    pub nlx_at_best: f32,
    pub kmh_at_best: f32,
}

pub fn scan(w: &mut Worker, p: &Prog, scan_ms: i64, roll_ms: i64, limit_ms: i64) -> ScanResult {
    let t0 = w.prefix.cut_user_ms;
    let keys0 = w.prefix.keys;
    let origin = w.prefix.origin;
    let total_ticks = ((limit_ms - t0) / script::TICK_MS) as usize;
    let approach: Vec<(bool, bool, i8)> = (0..total_ticks as i64).map(|i| p.keys(i * script::TICK_MS, keys0)).collect();
    let ev = w.prefix.with_tape(&KeyTape { start_ms: t0, ticks: approach.clone() });
    w.restore_prefix();
    w.sim.set_inputs(&ev).unwrap();
    let mut res = ScanResult { contact_ms: -1, best_release_ms: -1, ..Default::default() };
    res.best = Outcome { contact_ms: -1, over_ms: -1, finish_ms: -1, ..Default::default() };
    let mut base_out = Outcome { contact_ms: -1, over_ms: -1, finish_ms: -1, ..Default::default() };
    let mut tick = 0usize;
    loop {
        let s = match w.sim.step(1) {
            Ok(s) => s,
            Err(_) => break,
        };
        let t = s.time_ms as i64 - origin - script::TICK_MS;
        score_tick(&mut base_out, t, &s);
        tick += 1;
        if base_out.contact_ms >= 0 && res.contact_ms < 0 {
            res.contact_ms = base_out.contact_ms;
        }
        if t >= limit_ms || s.pos[1] < 55.0 && t > 12000 {
            break;
        }
        if res.contact_ms < 0 {
            if t > 15500 {
                break;
            }
            continue;
        }
        if t > res.contact_ms + scan_ms {
            break;
        }
        // release here: FL must be touching the wall now for it to matter
        let fl = crate::wheel_world(&s, 0);
        if !(s.wheel_contact[0] != 0 && fl[2] < WALL_Z + WHEEL_R + 0.05) {
            continue;
        }
        let snap = w.sim.capture();
        let mut rel: Vec<(bool, bool, i8)> = approach[..tick].to_vec();
        let roll_ticks = (roll_ms / script::TICK_MS) as usize;
        rel.extend(std::iter::repeat((true, false, 0)).take(roll_ticks));
        let rev = w.prefix.with_tape(&KeyTape { start_ms: t0, ticks: rel });
        w.sim.set_inputs(&rev).unwrap();
        let mut o = base_out;
        for _ in 0..roll_ticks {
            let s2 = match w.sim.step(1) {
                Ok(s) => s,
                Err(_) => break,
            };
            let t2 = s2.time_ms as i64 - origin - script::TICK_MS;
            score_tick(&mut o, t2, &s2);
            if s2.race_completed != 0 || (s2.pos[0] > FIN_X1 + 4.0 && s2.pos[2] > 470.0) || (o.y_max > 70.0 && s2.pos[1] < 65.0 && t2 > o.t_at_ymax + 300) {
                break;
            }
        }
        if o.y_max >= 70.0 {
            res.releases_climbing += 1;
        }
        if o.y_max >= 79.0 {
            res.releases_top += 1;
        }
        if o.over_ms >= 0 {
            res.releases_over += 1;
        }
        let rel_score = |q: &Outcome| -> f64 { (q.over_ms >= 0) as i32 as f64 * 100.0 + q.y_max as f64 + 2.0 * q.over_progress.min(6.0) as f64 + 0.05 * (q.x_at_ymax - 380.0).clamp(0.0, 40.0) as f64 + 0.3 * (q.x_high - 385.0).clamp(0.0, 50.0) as f64 };
        let better = res.best_release_ms < 0 || rel_score(&o) > rel_score(&res.best);
        if better {
            res.best = o;
            res.best_release_ms = t + script::TICK_MS;
            res.nlx_at_best = s.axes().0[2].abs();
            res.kmh_at_best = s.speed_kmh();
        }
        // back to the approach
        w.sim.restore(&snap).unwrap();
        w.sim.set_inputs(&ev).unwrap();
    }
    res
}

/// Release scan on a base script's own approach: at every tick from --from to
/// --to, keep the base inputs before it and release (accelerate only,
/// neutral steering, no brake) — how high does the car climb?
pub fn cmd_relscan_base(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let from: i64 = a.num("from", 13000);
    let to: i64 = a.num("to", 14600);
    let cuts: Vec<i64> = (from / 10..=to / 10).map(|c| c * 10).collect();
    let canonical2 = canonical.clone();
    let text2 = text.clone();
    let jobs: Vec<i64> = cuts.clone();
    // one worker per job (each cut is its own prefix)
    let results: std::sync::Mutex<Vec<(i64, Outcome, f32, u8, f32, f32)>> = std::sync::Mutex::new(vec![]);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads: usize = a.num("threads", 38);
    let mut sims: Vec<Sim> = (0..threads).map(|_| base.try_clone().unwrap()).collect();
    std::thread::scope(|sc| {
        for sim in sims.iter_mut() {
            let jobs = &jobs;
            let results = &results;
            let next = &next;
            let canonical = &canonical2;
            let text = &text2;
            sc.spawn(move || loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= jobs.len() {
                    break;
                }
                let cut = jobs[i];
                let prefix = Prefix::new(canonical, text, cut).unwrap();
                let mut w = Worker::new(sim, &prefix).unwrap();
                let s0 = {
                    w.restore_prefix();
                    w.sim.state()
                };
                let tape = KeyTape { start_ms: cut, ticks: vec![(true, false, 0); 300] };
                let o = w.eval(&tape, &EvalOpts { limit_ms: cut + 3000, contact_deadline_ms: 99999, trace: false }, None);
                results.lock().unwrap().push((cut, o, s0.axes().0[2].abs(), s0.wheel_sliding[0] * 2 + s0.wheel_contact[0], s0.speed_kmh(), s0.angvel[1]));
            });
        }
    });
    let mut r = results.into_inner().unwrap();
    r.sort_by_key(|x| x.0);
    println!("release_ms\tnlx\tFL(c+2*slip)\tkmh\tyawrate\ty_max\tover_ms\tfinish");
    for (cut, o, n, fl, kmh, yr) in r {
        println!("{cut}\t{n:.3}\t{fl}\t{kmh:.1}\t{yr:+.3}\t{:.2}\t{}\t{}", o.y_max, o.over_ms, o.finish_ms);
    }
}

impl Prog {
    pub fn mutate(&self, r: &mut Rng) -> Prog {
        let mut p = *self;
        let n = 1 + (r.next() % 3) as usize;
        for _ in 0..n {
            let d = r.range(-8, 8) * 10;
            match r.next() % 13 {
                9 => p.t_bgap = (p.t_bgap + d * 3).max(0),
                10 => p.bgap_ms = if p.bgap_ms == 0 { 60 } else { (p.bgap_ms + d).max(0) },
                11 => p.t_coast = (p.t_coast + d * 3).max(0),
                12 => p.coast_ms = if p.coast_ms == 0 { 60 } else { (p.coast_ms + d).max(0) },
                0 => p.t_left = (p.t_left + d).max(0),
                1 => p.left_ms = (p.left_ms + d).max(10),
                2 => p.t_brake = (p.t_brake + d).max(0),
                3 => p.t_right = (p.t_right + d).max(p.t_left + 10),
                4 => p.right_ms = (p.right_ms + d).max(0),
                5 => p.t_left2 = (p.t_left2 + d).max(0),
                6 => p.left2_ms = (p.left2_ms + d).max(0),
                7 => p.t_tap = (p.t_tap + d).max(0),
                _ => p.tap_ms = (p.tap_ms + d).max(0),
            }
        }
        p
    }
}

fn prog_score(r: &ScanResult) -> f64 {
    let mut s = r.best.y_max as f64 + 0.05 * r.releases_climbing as f64 + 0.2 * r.releases_top as f64 + 2.0 * r.best.over_progress.min(6.0) as f64 + 0.05 * (r.best.x_at_ymax - 380.0).clamp(0.0, 40.0) as f64 + 0.3 * (r.best.x_high - 385.0).clamp(0.0, 50.0) as f64;
    if r.best.over_ms >= 0 {
        s += 20.0 + 2.0 * r.releases_over as f64;
    }
    if r.best.finish_ms >= 0 {
        s += 50.0 + (24000 - r.best.finish_ms) as f64 / 100.0;
    }
    s
}

/// Hill-climb approach programs, each scored by its best release.
pub fn cmd_progclimb(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let prefix = crate::approach::load_prefix(a, &base);
    let threads: usize = a.num("threads", 38);
    let seconds: f64 = a.num("seconds", 180.0);
    let scan_ms: i64 = a.num("scan-ms", 2500);
    let roll_ms: i64 = a.num("roll-ms", 2600);
    let limit_ms: i64 = a.num("limit-ms", 19000);
    // seeds: the best programs of earlier scans (TSV rows from relscan --out)
    let mut seeds: Vec<(f64, Prog)> = Vec::new();
    if let Some(sp) = a.get("seed-progs") {
        for p in sp.split(';') {
            let n: Vec<i64> = p.split(',').map(|v| v.trim().parse().unwrap()).collect();
            seeds.push((1000.0, Prog::from_nums(&n)));
        }
    }
    for path in a.get("seeds").unwrap_or("").split(',').filter(|s| !s.is_empty()) {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| die(&e.to_string()));
        for line in text.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 29 {
                continue;
            }
            let n = |i: usize| f[i].parse::<i64>().unwrap_or(0);
            let p = Prog::from_nums(&(0..9).map(n).collect::<Vec<i64>>());
            let y: f64 = f[22].parse().unwrap_or(0.0);
            seeds.push((y, p));
        }
    }
    seeds.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap());
    seeds.truncate(threads * 2);
    eprintln!("{} seeds, best seed y {:.2}", seeds.len(), seeds.first().map(|s| s.0).unwrap_or(0.0));
    let mut workers: Vec<Worker> = (0..threads).map(|_| Worker::new(&mut base, &prefix).unwrap()).collect();
    let best: std::sync::Mutex<(f64, Prog, ScanResult)> = std::sync::Mutex::new((f64::MIN, Prog::default(), ScanResult::default()));
    let log = std::sync::Mutex::new(std::io::BufWriter::new(std::fs::File::create(a.req("out")).unwrap()));
    let start = std::time::Instant::now();
    std::thread::scope(|sc| {
        for (k, w) in workers.iter_mut().enumerate() {
            let seeds = &seeds;
            let best = &best;
            let log = &log;
            sc.spawn(move || {
                let mut r = Rng((k as u64 + 1) * 0x9E3779B97F4A7C15 | 1);
                let mut cur = seeds[k % seeds.len()].1;
                let mut cur_r = scan(w, &cur, scan_ms, roll_ms, limit_ms);
                let mut cur_s = prog_score(&cur_r);
                while start.elapsed().as_secs_f64() < seconds {
                    let cand = cur.mutate(&mut r);
                    let cr = scan(w, &cand, scan_ms, roll_ms, limit_ms);
                    let cs = prog_score(&cr);
                    if cs >= cur_s {
                        cur = cand;
                        cur_s = cs;
                        cur_r = cr;
                    }
                    let mut b = best.lock().unwrap();
                    if cur_s > b.0 + 1e-9 {
                        *b = (cur_s, cur, cur_r);
                        let line = format!("{:.0}s island {k} score {:.3} y_max {:.2} n_climb {} n_top {} n_over {} release {} finish {} | {}", start.elapsed().as_secs_f64(), cur_s, cur_r.best.y_max, cur_r.releases_climbing, cur_r.releases_top, cur_r.releases_over, cur_r.best_release_ms, cur_r.best.finish_ms, cur.row());
                        eprintln!("{line}");
                        let mut l = log.lock().unwrap();
                        writeln!(l, "{line}").unwrap();
                        l.flush().unwrap();
                    }
                }
            });
        }
    });
    let b = best.lock().unwrap();
    println!("BEST score {:.3}: {} | release {} | {}", b.0, b.1.row(), b.2.best_release_ms, b.2.best.row());
}

/// Write a full script: the prefix script's lines before the cut, then the
/// keyboard program until `release`, then accelerate only.
pub fn program_script(prefix_text: &str, cut: i64, keys0: (bool, bool, i8), p: &Prog, release: i64, end_ms: i64) -> String {
    let mut out = String::new();
    for line in prefix_text.lines() {
        let t = line.split_whitespace().next().unwrap_or("");
        let ms = (t.parse::<f64>().unwrap_or(-1.0) * 1000.0).round() as i64;
        if ms >= 0 && ms < cut {
            out.push_str(line);
            out.push('\n');
        }
    }
    let ts = script::fmt_time(cut);
    out.push_str(&format!("# keyboard from {ts} (tmnf-lift program {} release {})\n", p.row().replace('\t', ","), script::fmt_time(release)));
    out.push_str(&format!("{ts} rel left\n{ts} rel right\n{ts} steer 0\n{ts} press up\n{ts} rel down\n"));
    let ticks: Vec<(bool, bool, i8)> = (0..((end_ms - cut) / script::TICK_MS))
        .map(|i| {
            let t = i * script::TICK_MS;
            if cut + t >= release {
                (true, false, 0)
            } else {
                p.keys(t, keys0)
            }
        })
        .collect();
    out.push_str(&KeyTape { start_ms: cut, ticks }.to_script((true, false, 0)));
    out
}

pub fn cmd_progscript(a: &Args) {
    let map = a.req("map");
    let base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let prefix = crate::approach::load_prefix(a, &base);
    let n: Vec<i64> = a.req("prog").split(',').map(|v| v.trim().parse().unwrap()).collect();
    let p = Prog::from_nums(&n);
    let text = std::fs::read_to_string(a.req("prefix-script")).unwrap();
    let s = program_script(&text, prefix.cut_user_ms, prefix.keys, &p, a.num("release", 15000), a.num("end-ms", 26000));
    std::fs::write(a.req("out"), s).unwrap();
}

pub fn cmd_relscan(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let prefix = crate::approach::load_prefix(a, &base);
    let n: usize = a.num("n", 2000);
    let threads: usize = a.num("threads", 38);
    let mut rng = Rng(a.num("seed", 1u64) | 1);
    let scan_ms: i64 = a.num("scan-ms", 2500);
    let roll_ms: i64 = a.num("roll-ms", 2600);
    let limit_ms: i64 = a.num("limit-ms", 19000);
    let (tl0, tl1): (i64, i64) = (a.num("tleft-min", 0), a.num("tleft-max", 1500));
    let jobs: Vec<Prog> = (0..n).map(|_| Prog::random_in(&mut rng, tl0, tl1)).collect();
    eprintln!("prefix keys at cut {:?}; {} programs on {} threads", prefix.keys, n, threads);
    let outs = run_parallel(&mut base, &prefix, threads, &jobs, |w, p| scan(w, p, scan_ms, roll_ms, limit_ms));
    let mut f = std::io::BufWriter::new(std::fs::File::create(a.req("out")).unwrap());
    writeln!(f, "{}\tcontact_ms\tbest_release_ms\treleases_climbing\treleases_top\treleases_over\tnlx_at_best\tkmh_at_best\t{}", Prog::header(), Outcome::header()).unwrap();
    for (p, r) in jobs.iter().zip(outs.iter()) {
        writeln!(f, "{}\t{}\t{}\t{}\t{}\t{}\t{:.3}\t{:.1}\t{}", p.row(), r.contact_ms, r.best_release_ms, r.releases_climbing, r.releases_top, r.releases_over, r.nlx_at_best, r.kmh_at_best, r.best.row()).unwrap();
    }
    let climbing = outs.iter().filter(|r| r.releases_climbing > 0).count();
    let top = outs.iter().filter(|r| r.releases_top > 0).count();
    let over = outs.iter().filter(|r| r.releases_over > 0).count();
    println!("programs {n}: with a climbing release (y>=70) {climbing}, reaching the top (y>=79) {top}, getting over {over}");
    let mut idx: Vec<usize> = (0..n).collect();
    idx.sort_by(|&x, &y| {
        let (a, b) = (&outs[x], &outs[y]);
        (b.releases_over, b.releases_top, (b.best.y_max * 100.0) as i64).cmp(&(a.releases_over, a.releases_top, (a.best.y_max * 100.0) as i64))
    });
    println!("{}\tcontact\trelease\tn_climb\tn_top\tn_over\tnlx\tkmh\ty_max\tover_ms\tfinish", Prog::header());
    for &i in idx.iter().take(20) {
        let (p, r) = (&jobs[i], &outs[i]);
        println!("{}\t{}\t{}\t{}\t{}\t{}\t{:.3}\t{:.1}\t{:.2}\t{}\t{}", p.row(), r.contact_ms, r.best_release_ms, r.releases_climbing, r.releases_top, r.releases_over, r.nlx_at_best, r.kmh_at_best, r.best.y_max, r.best.over_ms, r.best.finish_ms);
    }
}

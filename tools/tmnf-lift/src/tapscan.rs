//! Tap scans: from a base script's state at a cut, one keyboard tap (left or
//! right, optionally with brake) of k ticks starting d ticks after the cut,
//! then accelerate-only (neutral) — does the car climb?
use crate::bench::*;
use crate::fv::*;
use crate::script;
use crate::{die, Args};

/// Two-tap scans for the over: from a climbing script, at each start time T,
/// press dir1 for k1 ticks then dir2 for k2 ticks, then neutral.
pub fn cmd_tapscan2(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let from: i64 = a.num("from", 15500);
    let to: i64 = a.num("to", 16800);
    let step: i64 = a.num("step", 50);
    let threads: usize = a.num("threads", 38);
    let prefix = Prefix::new(&canonical, &text, from).unwrap_or_else(|e| die(&e));
    let full = script::build_events(&canonical, &script::parse(&text).unwrap());
    let k1s: Vec<i64> = (1..=8).map(|k| k * 5).collect();
    let k2s: Vec<i64> = (0..=8).map(|k| k * 5).collect();
    let dirs: Vec<(i8, i8)> = vec![(-1, 1), (1, -1), (-1, 0), (1, 0), (-1, -1)];
    let mut jobs: Vec<(i64, i8, i64, i8, i64, bool)> = Vec::new();
    let mut t = from;
    while t <= to {
        for &(d1, d2) in &dirs {
            for &k1 in &k1s {
                for &k2 in &k2s {
                    if d2 == 0 && k2 > 0 || d1 == d2 && k2 > 0 {
                        continue;
                    }
                    for brk in [false, true] {
                        jobs.push((t, d1, k1, d2, k2, brk));
                    }
                }
            }
        }
        t += step;
    }
    let opts = EvalOpts { limit_ms: a.num("limit-ms", 23000), contact_deadline_ms: 99999, trace: false };
    let origin = prefix.origin;
    let outs = run_parallel(&mut base, &prefix, threads, &jobs, |w, &(t0, d1, k1, d2, k2, brk)| {
        let st = |t: i64| script::sim_time(origin, t);
        let mut ev: Vec<Event> = full.iter().copied().filter(|e| e.time_ms < st(t0) || e.is_structural()).collect();
        ev.push(Event::switch(st(t0), ACT_ACCELERATE, true));
        ev.push(Event::switch(st(t0), ACT_BRAKE, brk));
        ev.push(Event::steer(st(t0), d1 as i32 * STEER_FULL));
        let t1 = t0 + k1 * script::TICK_MS;
        ev.push(Event::steer(st(t1), d2 as i32 * STEER_FULL));
        let t2 = t1 + k2 * script::TICK_MS;
        ev.push(Event::steer(st(t2), 0));
        ev.push(Event::switch(st(t2), ACT_BRAKE, false));
        ev.sort_by_key(|e| e.time_ms);
        w.eval_events(&ev, &opts, None)
    });
    let mut idx: Vec<usize> = (0..jobs.len()).collect();
    idx.sort_by(|&x, &y| {
        let (a, b) = (&outs[x], &outs[y]);
        let ka = (a.finish_ms < 0, if a.finish_ms < 0 { i64::MAX } else { a.finish_ms }, a.over_ms < 0, -(a.over_progress * 100.0) as i64, -(a.x_high * 10.0) as i64);
        let kb = (b.finish_ms < 0, if b.finish_ms < 0 { i64::MAX } else { b.finish_ms }, b.over_ms < 0, -(b.over_progress * 100.0) as i64, -(b.x_high * 10.0) as i64);
        ka.cmp(&kb)
    });
    let overs = outs.iter().filter(|o| o.over_ms >= 0).count();
    let fins = outs.iter().filter(|o| o.finish_ms >= 0).count();
    println!("{} sequences: over {overs}, finish {fins}", jobs.len());
    println!("start\td1\tk1\td2\tk2\tbrake\ty_max\tx_high\tover_prog\tover_ms\tfinish_ms");
    for &i in idx.iter().take(25) {
        let (j, o) = (&jobs[i], &outs[i]);
        println!("{}\t{}\t{}\t{}\t{}\t{}\t{:.2}\t{:.1}\t{:.2}\t{}\t{}", j.0, j.1, j.2, j.3, j.4, j.5 as u8, o.y_max, o.x_high, o.over_progress, o.over_ms, o.finish_ms);
    }
}

pub fn cmd_tapscan(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let cut: i64 = a.num("cut", 14250);
    let prefix = Prefix::new(&canonical, &text, cut).unwrap_or_else(|e| die(&e));
    let threads: usize = a.num("threads", 38);
    let max_k: i64 = a.num("max-ticks", 40);
    let max_d: i64 = a.num("max-delay", 60);
    let mut jobs: Vec<(i8, bool, i64, i64)> = Vec::new();
    for dir in [-1i8, 1] {
        for brk in [false, true] {
            for d in 0..=max_d {
                for k in 1..=max_k {
                    jobs.push((dir, brk, d, k));
                }
            }
        }
    }
    // controls: neutral from the cut, and neutral+brake held d ticks
    let opts = EvalOpts { limit_ms: a.num("limit-ms", 21500), contact_deadline_ms: 99999, trace: false };
    let origin = prefix.origin;
    let outs = run_parallel(&mut base, &prefix, threads, &jobs, |w, &(dir, brk, d, k)| {
        let mut ev = w.prefix.events.clone();
        let st = |t: i64| script::sim_time(origin, t);
        ev.push(Event::switch(st(cut), ACT_ACCELERATE, true));
        ev.push(Event::switch(st(cut), ACT_BRAKE, false));
        ev.push(Event::steer(st(cut), 0));
        let t1 = cut + d * script::TICK_MS;
        let t2 = t1 + k * script::TICK_MS;
        ev.push(Event::steer(st(t1), dir as i32 * STEER_FULL));
        if brk {
            ev.push(Event::switch(st(t1), ACT_BRAKE, true));
            ev.push(Event::switch(st(t2), ACT_BRAKE, false));
        }
        ev.push(Event::steer(st(t2), 0));
        ev.sort_by_key(|e| e.time_ms);
        w.eval_events(&ev, &opts, None)
    });
    let mut f = std::io::BufWriter::new(std::fs::File::create(a.req("out")).unwrap());
    use std::io::Write;
    writeln!(f, "dir\tbrake\tdelay_ticks\ttap_ticks\t{}", Outcome::header()).unwrap();
    for (j, o) in jobs.iter().zip(outs.iter()) {
        writeln!(f, "{}\t{}\t{}\t{}\t{}", j.0, j.1 as u8, j.2, j.3, o.row()).unwrap();
    }
    // a compact map per (dir, brake): rows = delay, cols = tap length; cell = y_max bucket
    for dir in [-1i8, 1] {
        for brk in [false, true] {
            println!("\n{} tap{} — rows: delay after cut (ticks), cols: tap length 1..{} ticks; cell: y_max  .<66 :66-72 +72-78 #>=78 O=over", if dir < 0 { "LEFT" } else { "RIGHT" }, if brk { " + brake" } else { "" }, max_k);
            for d in (0..=max_d).step_by(2) {
                let mut line = format!("{:3} ", d);
                for k in 1..=max_k {
                    let i = jobs.iter().position(|j| *j == (dir, brk, d, k)).unwrap();
                    let o = &outs[i];
                    line.push(if o.over_ms >= 0 { 'O' } else if o.y_max >= 78.0 { '#' } else if o.y_max >= 72.0 { '+' } else if o.y_max >= 66.0 { ':' } else { '.' });
                }
                println!("{line}");
            }
        }
    }
}

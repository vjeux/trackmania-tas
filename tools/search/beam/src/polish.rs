//! `tmbeam polish --tape G --goal F --out DIR [--minutes M] [--seed S]`: make
//! one of our own runs faster by changing its inputs a little, many times.
//!
//! A change at tick T can only matter after T, so each batch picks a window,
//! restores the state just before it, and drives the rest of the race. A
//! candidate is kept when it finishes sooner, or at the same tick and is
//! further along then. A handful of different parents live side by side, so
//! that one early improvement does not close the others off.

use crate::goal::Goal;
use crate::search::{certify, speed};
use crate::{die, Args, Rng};
use forkoracle::inproc::*;
use std::path::Path;

#[derive(Clone)]
pub struct Run {
    pub tape: Vec<u32>,
    /// Ticks to the finish, less how far past the line the last tick went.
    pub score: f32,
}

fn steer(a: u32) -> i32 {
    a as u8 as i8 as i32
}

fn with(a: u32, s: i32) -> u32 {
    (a & !0xff) | (s.clamp(-127, 127) as i8 as u8 as u32)
}

/// One change at or after `lo`.
fn mutate(t: &mut Vec<u32>, rng: &mut Rng, lo: usize, hi: usize) {
    let n = 1 + rng.below(3);
    for _ in 0..n {
        let a = lo + rng.below(hi - lo);
        let len = [1, 2, 4, 8, 15, 30][rng.below(6)] + rng.below(4);
        let b = (a + len).min(t.len());
        match rng.below(8) {
            0 | 1 => {
                let d = [-127, -60, -25, -8, 8, 25, 60, 127][rng.below(8)];
                t[a..b].iter_mut().for_each(|x| *x = with(*x, steer(*x) + d));
            }
            2 => {
                let s = [-127, -64, 0, 64, 127][rng.below(5)];
                t[a..b].iter_mut().for_each(|x| *x = with(*x, s));
            }
            3 => {
                let p = [0u32, 1, 1, 2, 3][rng.below(5)] << 8;
                t[a..b].iter_mut().for_each(|x| *x = (*x & 0xff) | p);
            }
            4 => {
                // everything after `a` a little later, or a little sooner
                let k = 1 + rng.below(3);
                if rng.below(2) == 0 {
                    let x = t[a];
                    for _ in 0..k {
                        t.insert(a, x);
                        t.pop();
                    }
                } else {
                    let end = *t.last().unwrap();
                    for _ in 0..k {
                        t.remove(a);
                        t.push(end);
                    }
                }
            }
            5 => {
                // move one edge of the inputs
                if let Some(e) = (a.max(1)..t.len()).find(|&i| t[i] != t[i - 1]) {
                    let k = 1 + rng.below(4);
                    if rng.below(2) == 0 {
                        let x = t[e];
                        t[e.saturating_sub(k).max(lo)..e].fill(x);
                    } else {
                        let x = t[e - 1];
                        let to = (e + k).min(t.len());
                        t[e..to].fill(x);
                    }
                }
            }
            6 => t[a..b].iter_mut().for_each(|x| *x = 1 << 8 | (*x & 0xff)),
            _ => {
                // a smooth ramp between two steers
                let (p, q) = (steer(t[a]), [-127, -40, 0, 40, 127][rng.below(5)]);
                for i in a..b {
                    t[i] = with(t[i], p + (q - p) * (i - a) as i32 / (b - a) as i32);
                }
            }
        }
    }
}


/// Ticks to the finish, less how far past the line the last tick went, so that
/// a faster crossing breaks ties.
pub fn judge(g: &Goal, r: &Res, at: usize) -> Option<f32> {
    if r.flags & OK == 0 || r.finish == u32::MAX {
        return None;
    }
    let last = g.targets.last().unwrap();
    let axis = (0..3).min_by(|&i, &j| (last.hi[i] - last.lo[i]).total_cmp(&(last.hi[j] - last.lo[j]))).unwrap();
    let c = 0.5 * (last.lo[axis] + last.hi[axis]);
    let past = ((r.p[axis] - c).abs() / (speed(r) * 0.01).max(0.1)).min(3.0);
    Some((at + r.finish as usize) as f32 - 0.1 * past)
}

#[derive(Clone, Copy)]
pub struct Opt {
    pub batch: usize,
    pub keep: usize,
    pub span: usize,
    pub begin: usize,
    pub secs: f32,
    pub say: bool,
}

/// Slots `polish` needs: one per candidate, and one per lane.
pub fn slots(o: &Opt) -> usize {
    o.batch + LANES
}
const LANES: usize = 8;

pub fn measure(p: &mut Pool, g: &Goal, mut tape: Vec<u32>) -> Option<Run> {
    p.set_floor(g.floor);
    p.set_total(g.total);
    p.acts()[..tape.len()].copy_from_slice(&tape);
    let r = p.run(&[Job { parent: NONE, out: NONE, from: p.from as u32, n: tape.len() as u32, acts: 0, trace: NONE, ..Job::NEW }])[0];
    let score = judge(g, &r, 0)?;
    let end = *tape.last()?;
    tape.resize(r.finish as usize + 25, end);
    Some(Run { tape, score })
}

/// The run tick by tick, as a guide for others.
pub fn line(p: &mut Pool, g: &Goal, r: &Run) -> crate::line::Line {
    p.set_floor(g.floor);
    p.set_total(g.total);
    p.acts()[..r.tape.len()].copy_from_slice(&r.tape);
    let e = p.run(&[Job { from: p.from as u32, n: r.tape.len() as u32, trace: 0, ..Job::NEW }])[0];
    crate::line::Line::new(&p.trace()[..e.ticks as usize], r.score, p.race_start() as i64)
}

/// Improve `pool` in place for `o.secs`; the best run is first afterwards.
pub fn polish(p: &mut Pool, g: &Goal, pool: &mut Vec<Run>, o: &Opt, rng: &mut Rng) -> usize {
    let from = p.from;
    p.set_floor(g.floor);
    p.set_total(g.total);
    pool.sort_by(|a, b| a.score.total_cmp(&b.score));
    let first = pool[0].score;
    let clock = std::time::Instant::now();
    let (mut tried, mut whole, mut better, mut said, mut line) = (0usize, 0usize, 0usize, f32::INFINITY, 0.0f32);
    while clock.elapsed().as_secs_f32() < o.secs {
        let (mut starts, mut pre, mut off) = (Vec::new(), Vec::new(), 0);
        for k in 0..LANES {
            let i = rng.below(pool.len()).min(rng.below(pool.len()));
            let len = pool[i].score as usize;
            let lo = o.begin + rng.below(len.saturating_sub(o.begin + 5).max(1));
            // Where the lane is looked at again before the rest is driven.
            let mid = (lo + o.span + 30).min(len + 1);
            p.acts()[off..off + lo].copy_from_slice(&pool[i].tape[..lo]);
            pre.push(Job { parent: NONE, out: (o.batch + k) as u32, from: from as u32, n: lo as u32, acts: off as u32, trace: NONE, ..Job::NEW });
            off += lo;
            starts.push((i, lo, mid, len));
        }
        p.run(&pre);
        let mut jobs = Vec::with_capacity(o.batch);
        let mut tapes: Vec<Vec<u32>> = Vec::with_capacity(o.batch);
        for j in 0..o.batch {
            let (i, lo, mid, len) = starts[j % LANES];
            let mut t = pool[i].tape.clone();
            if j >= LANES {
                // the first of each lane is the parent itself
                mutate(&mut t, rng, lo, (lo + o.span).min(len));
            }
            p.acts()[off..off + mid - lo].copy_from_slice(&t[lo..mid]);
            jobs.push(Job { parent: (o.batch + j % LANES) as u32, out: j as u32, from: (from + lo) as u32, n: (mid - lo) as u32, acts: off as u32, trace: NONE, ..Job::NEW });
            off += mid - lo;
            tapes.push(t);
        }
        let half = p.run(&jobs);
        tried += jobs.len();
        // Go on with those that look no worse than the parent to someone.
        let mut go: Vec<usize> = Vec::new();
        let mut done: Vec<(usize, f32)> = Vec::new();
        for k in 0..LANES {
            let mut mine: Vec<usize> = Vec::new();
            for j in (k..o.batch).step_by(LANES) {
                match judge(g, &half[j], starts[k].1) {
                    Some(s) => done.push((j, s)),
                    None if half[j].flags & OK != 0 && half[j].flags & FELL == 0 => mine.push(j),
                    None => {}
                }
            }
            let stage = |r: &Res| g.targets.iter().position(|t| t.gate.is_some_and(|n| n > r.cps)).unwrap_or(0);
            let room = (o.batch / LANES / 24).max(6);
            for (a, vm) in [(40.0, 150.0), (75.0, 170.0), (130.0, 200.0)] {
                let mut v: Vec<(f32, usize)> = mine.iter().map(|&j| (g.eta(stage(&half[j]), &half[j].p, &half[j].v, a, vm), j)).collect();
                v.sort_by(|a, b| a.0.total_cmp(&b.0));
                go.extend(v.iter().take(room).map(|x| x.1));
            }
            go.extend((0..4).filter(|_| !mine.is_empty()).map(|_| mine[rng.below(mine.len())]));
        }
        go.sort_unstable();
        go.dedup();
        let rest: Vec<Job> = go
            .iter()
            .map(|&j| {
                let (_, _, mid, len) = starts[j % LANES];
                let n = (len + 1 - mid).min(tapes[j].len() - mid).max(1);
                p.acts()[off..off + n].copy_from_slice(&tapes[j][mid..mid + n]);
                off += n;
                Job { parent: j as u32, out: NONE, from: (from + mid) as u32, n: n as u32, acts: (off - n) as u32, trace: NONE, ..Job::NEW }
            })
            .collect();
        whole += rest.len();
        for (r, &j) in p.run(&rest).iter().zip(&go) {
            if let Some(s) = judge(g, r, starts[j % LANES].2) {
                done.push((j, s));
            }
        }
        for (j, score) in done {
            let worst = pool.last().unwrap().score;
            if (pool.len() < o.keep || score < worst) && pool.iter().all(|x| (x.score - score).abs() > 1e-4) {
                better += (score < pool[0].score) as usize;
                pool.push(Run { tape: tapes[j].clone(), score });
                pool.sort_by(|a, b| a.score.total_cmp(&b.score));
                pool.truncate(o.keep);
            }
        }
        let now = clock.elapsed().as_secs_f32();
        if o.say && pool[0].score.ceil() < said && now > line {
            said = pool[0].score.ceil();
            line = now + 5.0;
            println!("  {now:.0} s: {:.2} ticks ({tried} tried, {whole} to the end, {better} times better)", pool[0].score);
        }
    }
    if o.say {
        println!("  {tried} tried, {:.0}/s, {whole} to the end: {first:.2} -> {:.2} ticks", tried as f32 / clock.elapsed().as_secs_f32(), pool[0].score);
    }
    tried
}

pub fn run(a: &Args) {
    let g = Goal::load(a.need("--goal")).unwrap_or_else(die);
    let o = Opt { batch: a.num("--batch", 6000), keep: a.num("--parents", 12), span: a.num("--span", 120), begin: a.num("--after", 0), secs: a.num("--minutes", 5.0f32) * 60.0, say: true };
    let mut p = crate::pool(a, slots(&o));
    let from = p.from;
    let mut pool: Vec<Run> = Vec::new();
    for t in a.all("--tape") {
        match measure(&mut p, &g, crate::phys::load(t, from)) {
            Some(r) => pool.push(r),
            None => println!("{t} does not finish here"),
        }
    }
    if pool.is_empty() {
        die::<()>("nothing to polish");
    }
    polish(&mut p, &g, &mut pool, &o, &mut Rng::new(a.num("--seed", 1)));
    drop(p);
    let tapes: Vec<Vec<u32>> = pool.into_iter().map(|r| r.tape).collect();
    certify(a, &tapes, from, Path::new(a.need("--out")), &format!("p{}", a.num("--seed", 1)));
}

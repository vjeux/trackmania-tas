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
struct Run {
    tape: Vec<u32>,
    /// Ticks to the finish, less how far past the line the last tick went.
    score: f32,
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

pub fn run(a: &Args) {
    let g = Goal::load(a.need("--goal")).unwrap_or_else(die);
    let batch: usize = a.num("--batch", 4000);
    let keep: usize = a.num("--parents", 12);
    let span: usize = a.num("--span", 120);
    let mut p = crate::pool(a, 64);
    p.set_floor(g.floor);
    p.set_total(g.total);
    let from = p.from;
    let mut rng = Rng::new(a.num("--seed", 1));
    let last = g.targets.last().unwrap().clone();
    let judge = |r: &Res, at: usize| -> Option<f32> {
        // The plane may be any axis: the distance past it is what the speed
        // makes of one tick, so a faster crossing breaks ties.
        (r.flags & OK != 0 && r.finish != u32::MAX).then(|| {
            let axis = (0..3).min_by(|&i, &j| (last.hi[i] - last.lo[i]).total_cmp(&(last.hi[j] - last.lo[j]))).unwrap();
            let c = 0.5 * (last.lo[axis] + last.hi[axis]);
            let past = ((r.p[axis] - c).abs() / (speed(r) * 0.01).max(0.1)).min(3.0);
            (at + r.finish as usize) as f32 - 0.1 * past
        })
    };
    let mut pool: Vec<Run> = Vec::new();
    for t in a.all("--tape") {
        let tape = crate::phys::load(t, from);
        p.acts()[..tape.len()].copy_from_slice(&tape);
        let r = p.run(&[Job { parent: NONE, out: NONE, from: from as u32, n: tape.len() as u32, acts: 0, trace: NONE, pose: NONE }])[0];
        match judge(&r, 0) {
            Some(score) => {
                let mut tape = tape;
                tape.truncate(r.finish as usize + 25);
                pool.push(Run { tape, score })
            }
            None => println!("{t} does not finish here"),
        }
    }
    if pool.is_empty() {
        die::<()>("nothing to polish");
    }
    pool.sort_by(|a, b| a.score.total_cmp(&b.score));
    let begin: usize = a.num("--after", 0);
    let clock = std::time::Instant::now();
    let limit = a.num("--minutes", 5.0f32) * 60.0;
    let mut said = f32::INFINITY;
    let (mut tried, mut better, mut round, mut line) = (0usize, 0usize, 0usize, 0.0f32);
    let first = pool[0].score;
    while clock.elapsed().as_secs_f32() < limit {
        round += 1;
        // Several windows a batch: one per parent state.
        let lanes = 8usize;
        let mut starts = Vec::new();
        let mut pre = Vec::new();
        let mut off = 0;
        for k in 0..lanes {
            let i = rng.below(pool.len()).min(rng.below(pool.len()));
            let len = pool[i].score as usize;
            let lo = begin + rng.below(len.saturating_sub(begin + 5).max(1));
            p.acts()[off..off + lo].copy_from_slice(&pool[i].tape[..lo]);
            pre.push(Job { parent: NONE, out: k as u32, from: from as u32, n: lo as u32, acts: off as u32, trace: NONE, pose: NONE });
            off += lo;
            starts.push((i, lo, len));
        }
        p.run(&pre);
        let mut jobs = Vec::with_capacity(batch);
        let mut tapes: Vec<(usize, Vec<u32>)> = Vec::with_capacity(batch);
        for j in 0..batch {
            let k = j % lanes;
            let (i, lo, len) = starts[k];
            let mut t = pool[i].tape.clone();
            mutate(&mut t, &mut rng, lo, (lo + span).min(len));
            // Longer than the parent's race is a loss: stop there.
            let n = (len + 1 - lo).min(t.len() - lo);
            p.acts()[off..off + n].copy_from_slice(&t[lo..lo + n]);
            jobs.push(Job { parent: k as u32, out: NONE, from: (from + lo) as u32, n: n as u32, acts: off as u32, trace: NONE, pose: NONE });
            off += n;
            tapes.push((i, t));
        }
        let res = p.run(&jobs);
        tried += jobs.len();
        for (j, r) in res.iter().enumerate() {
            let (i, lo, _) = starts[j % lanes];
            let _ = i;
            if let Some(score) = judge(r, lo) {
                let worst = pool.last().unwrap().score;
                if (pool.len() < keep || score < worst) && pool.iter().all(|x| (x.score - score).abs() > 1e-4) {
                    better += (score < pool[0].score) as usize;
                    pool.push(Run { tape: tapes[j].1.clone(), score });
                }
            }
        }
        pool.sort_by(|a, b| a.score.total_cmp(&b.score));
        pool.truncate(keep);
        let now = clock.elapsed().as_secs_f32();
        if pool[0].score.ceil() < said && now > line {
            said = pool[0].score.ceil();
            line = now + 5.0;
            println!("  {:.0} s: {:.2} ticks ({tried} tried, {better} times better)", now, pool[0].score);
        }
    }
    println!("  {round} rounds, {tried} tried, {:.0}/s: {first:.2} -> {:.2} ticks", tried as f32 / clock.elapsed().as_secs_f32(), pool[0].score);
    drop(p);
    let tapes: Vec<Vec<u32>> = pool.into_iter().map(|r| r.tape).collect();
    certify(a, &tapes, from, Path::new(a.need("--out")), &format!("p{}", a.num("--seed", 1)));
}

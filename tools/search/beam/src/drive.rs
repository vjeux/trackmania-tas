//! `tmbeam drive --spec "200:G:0,30:G:-127,..." [--tape G --at T] [--fan N]`
//!
//! Drive a hand-written idea and read what the car did. A segment is
//! TICKS:PEDALS:STEER, pedals G, B, GB or -. With `--tape`, the spec starts
//! from tick T of that run. With `--fan N`, the spec is followed by every held
//! input for N ticks, one line each: what the controls do from there.

use crate::search::{axis, speed};
use crate::{die, Args};
use forkoracle::inproc::*;

pub fn spec(s: &str) -> Vec<u32> {
    let mut v = Vec::new();
    for g in s.split(',').filter(|g| !g.is_empty()) {
        let f: Vec<&str> = g.split(':').collect();
        let n: usize = f[0].parse().unwrap_or_else(|_| die(format!("segment {g}")));
        let st: i8 = f.get(2).and_then(|x| x.parse().ok()).unwrap_or(0);
        v.extend(vec![pack(st, f[1].contains('G'), f[1].contains('B')); n]);
    }
    v
}

pub fn deg(q: &[f32; 4]) -> [f32; 3] {
    let (u, f) = (axis(q, 1), axis(q, 2));
    let left = [1.0 - 2.0 * (q[2] * q[2] + q[3] * q[3]), 2.0 * (q[1] * q[2] + q[0] * q[3])];
    [f[0].atan2(f[2]).to_degrees(), f[1].asin().to_degrees(), left[1].atan2(u[1]).to_degrees()]
}

pub fn line(t: usize, s: &Res, prev: &Res, dt: f32, inp: u32) {
    let a: [f32; 3] = std::array::from_fn(|i| (s.v[i] - prev.v[i]) / dt + if i == 1 { 25.0 } else { 0.0 });
    let dot = |x: &[f32; 3]| a[0] * x[0] + a[1] * x[1] + a[2] * x[2];
    let d = deg(&s.q);
    // since the reactor began to feel a surface; the race starts at 2200 ms
    let age = if s.felt == 0 { -1.0 } else { (2200 + 10 * t as i64 - s.felt as i64) as f32 * 0.001 };
    println!(
        "{:5.2} pos {:6.1} {:5.1} {:6.1}  {:4.0} km/h v {:5.0}{:5.0}{:5.0} | yaw {:4.0} pitch {:4.0} roll {:4.0} | push up {:5.0} fwd {:5.0} | {:04b} g{} gm{} ix{} r{}{} age {:5.2} air {:.1} {:.1} {:.1} cp{} | {}{}{:4}",
        t as f32 / 100.0, s.p[0], s.p[1], s.p[2], speed(s) * 3.6, s.v[0], s.v[1], s.v[2], d[0], d[1], d[2], dot(&axis(&s.q, 1)), dot(&axis(&s.q, 2)),
        s.flags & 15, s.flags >> 4 & 1, s.flags >> 5 & 1, s.flags >> 6 & 1, s.flags >> 8 & 3, s.flags >> 10 & 3, age, s.air[0], s.air[1], s.air[2], s.cps,
        if inp >> 8 & 1 != 0 { "G" } else { "." }, if inp >> 9 & 1 != 0 { "B" } else { "." }, inp as u8 as i8
    );
}

pub fn run(a: &Args) {
    let mut p = crate::pool(a, 8);
    p.set_total(a.num("--total", 3));
    let from = p.from;
    let mut tape = a.get("--tape").map(|t| crate::phys::load(t, from)).unwrap_or_default();
    let at = a.num("--at", 0usize).min(tape.len());
    tape.truncate(at);
    tape.extend(spec(a.get("--spec").unwrap_or("")));
    let fan: usize = a.num("--fan", 0);
    let every: usize = a.num("--every", 25);
    let n = tape.len();
    p.acts()[..n].copy_from_slice(&tape);
    let r = p.run(&[Job { parent: NONE, out: 1, from: from as u32, n: n as u32, acts: 0, trace: 0, ..Job::NEW }])[0];
    let tr: Vec<Res> = p.trace()[..r.ticks as usize].to_vec();
    let mut prev = 0usize;
    for t in 0..tr.len() {
        let show = t + 1 > a.num("--show", at) && ((t + 1) % every == 0 || (t > 0 && (tr[t].flags ^ tr[t - 1].flags) & 0xf00 != 0) || t + 1 == tr.len());
        if show {
            line(t + 1, &tr[t], &tr[prev], ((t - prev).max(1)) as f32 * 0.01, tape[t]);
            prev = t;
        }
    }
    if fan == 0 {
        return;
    }
    println!("each input held for {fan} ticks from there:");
    let mut jobs = Vec::new();
    let mut k = n;
    for (g, b) in [(true, false), (true, true), (false, false), (false, true)] {
        for s in [-127i8, 0, 127] {
            p.acts()[k..k + fan].fill(pack(s, g, b));
            jobs.push(Job { parent: 1, out: NONE, from: (from + n) as u32, n: fan as u32, acts: k as u32, trace: (jobs.len() * fan) as u32, ..Job::NEW });
            k += fan;
        }
    }
    let res = p.run(&jobs);
    let step = a.num("--step", fan / 2);
    for (i, r) in res.iter().enumerate() {
        let inp = p.acts()[jobs[i].acts as usize];
        let t = &p.trace()[i * fan..i * fan + r.ticks as usize];
        let mut prev = *tr.last().unwrap();
        let mut q = step;
        while q <= t.len() {
            line(n + q, &t[q - 1], &prev, step as f32 * 0.01, inp);
            prev = t[q - 1];
            q += step;
        }
    }
}

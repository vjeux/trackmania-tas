//! One of our own runs as a guide: how soon could this car be finished, if it
//! joined that run somewhere ahead and did as well from there?
//!
//! The distance to a gate says nothing about what is in between, and an arrival
//! time for a point that may push any way it likes does not either. A run that
//! got through is a proof that its states can be driven on from. The cost of
//! joining is the time a point with a bounded push needs to take over the
//! run's place AND velocity, plus something for attitude, spin and a reactor
//! that is not the one the run had there.

use forkoracle::inproc::*;

struct Node {
    p: [f32; 3],
    v: [f32; 3],
    q: [f32; 4],
    w: [f32; 3],
    /// Seconds this run still needed.
    go: f32,
    cps: u32,
    kind: u32,
    /// Seconds left on the reactor.
    left: f32,
}

pub struct Line {
    at: Vec<Node>,
}

const TOP: f32 = 270.0;

fn left(r: &Res, race: i64) -> f32 {
    if r.flags >> 8 & 3 == 0 { 0.0 } else { (r.until as i64 - race) as f32 * 0.001 }
}

/// The soonest that a push of at most `a`, linear in time, takes the car from
/// rest frame offset `d` and velocity `v` to velocity `w`. INFINITY past `cap`.
fn join(d: &[f32; 3], v: &[f32; 3], w: &[f32; 3], a: f32, from: f32, cap: f32) -> f32 {
    let ok = |t: f32| -> bool {
        let (mut x, mut y) = (0.0, 0.0);
        for i in 0..3 {
            let s = 6.0 * (d[i] - v[i] * t) / (t * t);
            let k = (w[i] - v[i]) / t;
            x += (s - 2.0 * k).powi(2);
            y += (4.0 * k - s).powi(2);
        }
        x.max(y) <= a * a
    };
    let mut t = from.max(0.02);
    if ok(t) {
        return t;
    }
    let sum: [f32; 3] = std::array::from_fn(|i| v[i] + w[i]);
    let s2 = sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2];
    let mid = 2.0 * (d[0] * sum[0] + d[1] * sum[1] + d[2] * sum[2]) / s2.max(1.0);
    if mid > t && mid < cap && ok(mid) {
        let (mut l, mut h) = (t, mid);
        for _ in 0..6 {
            let m = 0.5 * (l + h);
            if ok(m) { h = m } else { l = m }
        }
        return h;
    }
    let mut l = t;
    while !ok(t) {
        l = t;
        t = t * 1.12 + 0.01;
        if l > cap {
            return f32::INFINITY;
        }
    }
    for _ in 0..4 {
        let m = 0.5 * (l + t);
        if ok(m) { t = m } else { l = m }
    }
    t
}

impl Line {
    /// `way`: the run tick by tick from the start line; `score`: ticks to its
    /// finish; `start`: the race clock at tick 0, ms.
    pub fn new(way: &[Res], score: f32, start: i64) -> Line {
        let at = way
            .iter()
            .enumerate()
            .step_by(2)
            .filter(|(i, _)| (*i as f32) < score)
            .map(|(i, r)| Node { p: r.p, v: r.v, q: r.q, w: r.w, go: (score - (i + 1) as f32) * 0.01, cps: r.cps, kind: r.flags >> 8 & 15, left: left(r, start + 10 * (i as i64 + 1)) })
            .collect();
        Line { at }
    }

    /// Seconds to the finish for this car by way of this run.
    pub fn to_go(&self, r: &Res, race: i64, a: f32) -> f32 {
        let mut best = 90.0f32;
        let mine = left(r, race);
        for n in &self.at {
            if n.cps != r.cps || n.go >= best {
                continue;
            }
            let d: [f32; 3] = std::array::from_fn(|i| n.p[i] - r.p[i]);
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let dv = ((n.v[0] - r.v[0]).powi(2) + (n.v[1] - r.v[1]).powi(2) + (n.v[2] - r.v[2]).powi(2)).sqrt();
            let t0 = (len / TOP).max(dv / a);
            if n.go + t0 >= best {
                continue;
            }
            let dot = (n.q[0] * r.q[0] + n.q[1] * r.q[1] + n.q[2] * r.q[2] + n.q[3] * r.q[3]).abs().min(1.0);
            let spin = ((n.w[0] - r.w[0]).powi(2) + (n.w[1] - r.w[1]).powi(2) + (n.w[2] - r.w[2]).powi(2)).sqrt();
            let mut soft = 0.3 * dot.acos() + 0.03 * spin.min(10.0);
            if n.kind != 0 {
                if (r.flags >> 8 & 15) != n.kind {
                    soft += 0.4;
                }
                // it must last as long from there as it did for the run
                soft += (0.15 * (n.left - (mine - t0) - 0.3)).clamp(0.0, 0.5);
            }
            let base = n.go + soft;
            if base + t0 >= best {
                continue;
            }
            best = best.min(base + join(&d, &r.v, &n.v, a, t0, best - base));
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn on_the_run_ahead_of_it_and_behind() {
        // Straight along x, 50 m/s and gaining 20 a second.
        let way: Vec<Res> = (1..=400).map(|i| { let t = i as f32 * 0.01; Res { q: [1.0, 0.0, 0.0, 0.0], p: [50.0 * t + 10.0 * t * t, 0.0, 0.0], v: [50.0 + 20.0 * t, 0.0, 0.0], flags: OK, ..Res::default() } }).collect();
        let l = Line::new(&way, 400.0, 2200);
        let on = l.to_go(&way[99], 3200, 21.0);
        assert!((on - 3.0).abs() < 0.03, "{on}");
        let ahead = l.to_go(&Res { v: [90.0, 0.0, 0.0], ..way[99] }, 3200, 21.0);
        assert!(ahead < 2.95, "{ahead}");
        let behind = l.to_go(&Res { v: [-40.0, 0.0, 0.0], ..way[99] }, 3200, 21.0);
        assert!(behind > 3.5, "{behind}");
        let rolled = l.to_go(&Res { q: [0.0, 0.0, 0.0, 1.0], ..way[99] }, 3200, 21.0);
        assert!(rolled > on + 0.3, "{rolled}");
    }
}

//! What "closer to the finish" means, from the MAP FILE only.
//!
//! An ordered list of boxes: the checkpoints and the finish as the map places
//! them, plus optional soft `via` boxes. The distance to go is the straight
//! line through the remaining boxes, each leg to the nearest point of the next
//! one. It is optimistic on purpose: it never says a wall is the way round, and
//! never says it is not. No recorded line is read anywhere.


#[derive(Clone, Debug)]
pub struct Target {
    pub name: String,
    pub lo: [f32; 3],
    pub hi: [f32; 3],
    /// Some(n): passed once the ENGINE has credited n gates. None: a via.
    pub gate: Option<u32>,
    /// Nothing holds the car up on the way there: gravity counts.
    pub air: bool,
}

#[derive(Clone, Debug)]
pub struct Goal {
    pub targets: Vec<Target>,
    pub floor: f32,
    /// Gates the engine counts, the finish included.
    pub total: u32,
}

impl Goal {
    /// Lines: `gate|via NAME x0 y0 z0 x1 y1 z1 [air]` and `floor Y`.
    pub fn load(path: &str) -> Result<Goal, String> {
        let txt = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let mut g = Goal { targets: Vec::new(), floor: f32::NEG_INFINITY, total: 0 };
        for (n, l) in txt.lines().enumerate() {
            let f: Vec<&str> = l.split('#').next().unwrap_or("").split_whitespace().collect();
            let num = |i: usize| -> Result<f32, String> {
                f.get(i).and_then(|v| v.parse().ok()).ok_or(format!("{path}:{}: field {i}", n + 1))
            };
            match f.first().copied() {
                None => {}
                Some("floor") => g.floor = num(1)?,
                Some(k @ ("gate" | "via")) => {
                    let (a, b) = ([num(2)?, num(3)?, num(4)?], [num(5)?, num(6)?, num(7)?]);
                    let gate = (k == "gate").then(|| {
                        g.total += 1;
                        g.total
                    });
                    g.targets.push(Target {
                        name: f[1].to_string(),
                        lo: std::array::from_fn(|i| a[i].min(b[i])),
                        hi: std::array::from_fn(|i| a[i].max(b[i])),
                        gate,
                        air: f.get(8) == Some(&"air"),
                    });
                }
                Some(o) => return Err(format!("{path}:{}: {o}?", n + 1)),
            }
        }
        if g.total == 0 {
            return Err(format!("{path}: no gate"));
        }
        Ok(g)
    }
}

fn gap(p: &[f32; 3], t: &Target) -> f32 {
    (0..3).map(|i| (p[i].clamp(t.lo[i], t.hi[i]) - p[i]).powi(2)).sum::<f32>().sqrt()
}

impl Goal {
    pub fn advance(&self, mut stage: usize, cps: u32, p: &[f32; 3]) -> usize {
        while let Some(t) = self.targets.get(stage) {
            let done = match t.gate {
                Some(n) => cps >= n,
                // A later gate credited means the via no longer matters.
                None => gap(p, t) == 0.0 || self.targets[stage..].iter().find_map(|x| x.gate).is_some_and(|n| cps >= n),
            };
            if !done {
                break;
            }
            stage += 1;
        }
        stage
    }

    pub fn distance(&self, stage: usize, p: &[f32; 3]) -> f32 {
        let (mut at, mut d) = (*p, 0.0);
        for t in &self.targets[stage.min(self.targets.len())..] {
            d += gap(&at, t);
            at = std::array::from_fn(|i| at[i].clamp(t.lo[i], t.hi[i]));
        }
        d
    }

    /// The distance left after `tau` seconds of the present acceleration. A
    /// gate counts as taken when the path comes within 3 m of its opening.
    pub fn ahead(&self, mut stage: usize, p: &[f32; 3], v: &[f32; 3], a: &[f32; 3], tau: f32) -> f32 {
        let n = (tau / 0.05).round() as usize;
        let mut q = *p;
        for i in 1..=n {
            let t = i as f32 * 0.05;
            q = std::array::from_fn(|j| p[j] + v[j] * t + 0.5 * a[j] * t * t);
            while self.targets.get(stage).is_some_and(|x| gap(&q, x) < 3.0) {
                stage += 1;
            }
        }
        self.distance(stage, &q)
    }
}

/// Does the way from `a` to `b` touch the box? A tenth of a second at 600 km/h
/// is 17 m: a gate is thinner than that.
pub fn crosses(a: &[f32; 3], b: &[f32; 3], t: &Target, slack: f32) -> bool {
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for i in 0..3 {
        let (l, h, d) = (t.lo[i] - slack, t.hi[i] + slack, b[i] - a[i]);
        if d.abs() < 1e-6 {
            if a[i] < l || a[i] > h {
                return false;
            }
        } else {
            let (x, y) = ((l - a[i]) / d, (h - a[i]) / d);
            lo = lo.max(x.min(y));
            hi = hi.min(x.max(y));
        }
    }
    lo <= hi
}

const G: f32 = 25.0;

struct Leg {
    time: f32,
    at: [f32; 3],
    v: [f32; 3],
}

/// The soonest a point can be in the box when all it can do is push with `a`
/// m/s2 in any direction, never faster than `vm`. The velocity it has counts
/// for and against it, which a distance does not see.
fn reach(lo: &[f32; 3], hi: &[f32; 3], p: &[f32; 3], v: &[f32; 3], a: f32, vm: f32, g: f32) -> Leg {
    let drift = |t: f32| -> [f32; 3] { [p[0] + v[0] * t, p[1] + v[1] * t - 0.5 * g * t * t, p[2] + v[2] * t] };
    let near = |q: &[f32; 3]| -> [f32; 3] { std::array::from_fn(|i| q[i].clamp(lo[i], hi[i])) };
    let off = |q: &[f32; 3]| -> f32 { let n = near(q); ((n[0] - q[0]).powi(2) + (n[1] - q[1]).powi(2) + (n[2] - q[2]).powi(2)).sqrt() };
    let d0 = off(p);
    if d0 == 0.0 {
        return Leg { time: 0.0, at: *p, v: *v };
    }
    let short = |t: f32| off(&drift(t)) > 0.5 * a * t * t;
    let mut t = d0 / vm;
    if short(t) {
        let mut l = t;
        let mut h = t;
        while short(h) && h < 60.0 {
            l = h;
            h += (0.12 * h).max(0.08);
        }
        for _ in 0..7 {
            let m = 0.5 * (l + h);
            if short(m) {
                l = m
            } else {
                h = m
            }
        }
        t = h;
    }
    let d = drift(t);
    let at = near(&d);
    let mut w: [f32; 3] = std::array::from_fn(|i| v[i] + 2.0 * (at[i] - d[i]) / t - if i == 1 { g * t } else { 0.0 });
    let s = (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt();
    if s > vm {
        w = w.map(|x| x * vm / s);
    }
    Leg { time: t, at, v: w }
}

impl Goal {
    pub fn advance2(&self, mut stage: usize, cps: u32, from: &[f32; 3], p: &[f32; 3]) -> usize {
        while let Some(t) = self.targets.get(stage) {
            let done = match t.gate {
                Some(n) => cps >= n,
                None => crosses(from, p, t, 0.5) || self.targets[stage..].iter().find_map(|x| x.gate).is_some_and(|n| cps >= n),
            };
            if !done {
                break;
            }
            stage += 1;
        }
        stage
    }

    /// Seconds to go for a point that can push `a` m/s2 any way it likes up to
    /// `vm`. At each gate it may take the soonest crossing, or the one nearest
    /// to where it goes next.
    pub fn eta(&self, stage: usize, p: &[f32; 3], v: &[f32; 3], a: f32, vm: f32) -> f32 {
        self.eta_n(stage, p, v, a, vm, 2)
    }

    fn eta_n(&self, stage: usize, p: &[f32; 3], v: &[f32; 3], a: f32, vm: f32, wide: usize) -> f32 {
        let Some(t) = self.targets.get(stage) else { return 0.0 };
        let g = if t.air { G } else { 0.0 };
        let l = reach(&t.lo, &t.hi, p, v, a, vm, g);
        let Some(next) = self.targets.get(stage + 1) else { return l.time };
        let mut best = l.time + self.eta_n(stage + 1, &l.at, &l.v, a, vm, wide.saturating_sub(1));
        if wide > 0 {
            let q: [f32; 3] = std::array::from_fn(|i| {
                let c = p[i].clamp(next.lo[i], next.hi[i]);
                c.clamp(t.lo[i], t.hi[i])
            });
            let l = reach(&q, &q, p, v, a, vm, g);
            best = best.min(l.time + self.eta_n(stage + 1, &l.at, &l.v, a, vm, wide - 1));
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn velocity_counts() {
        let t = Target { name: "x".into(), lo: [100.0, 0.0, -5.0], hi: [100.0, 5.0, 5.0], gate: Some(1), air: false };
        let g = Goal { targets: vec![t.clone()], floor: 0.0, total: 1 };
        let still = g.eta(0, &[0.0; 3], &[0.0; 3], 50.0, 200.0);
        assert!((still - 2.0).abs() < 0.02, "{still}");
        let away = g.eta(0, &[0.0; 3], &[-50.0, 0.0, 0.0], 50.0, 200.0);
        assert!((away - (1.0 + 5f32.sqrt())).abs() < 0.05, "{away}");
        assert!(g.eta(0, &[0.0; 3], &[50.0, 0.0, 0.0], 50.0, 200.0) < still);
        assert!(crosses(&[90.0, 1.0, 0.0], &[110.0, 1.0, 0.0], &t, 0.5) && !crosses(&[90.0, 9.0, 0.0], &[110.0, 9.0, 0.0], &t, 0.5));
    }
}

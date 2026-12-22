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
}

#[derive(Clone, Debug)]
pub struct Goal {
    pub targets: Vec<Target>,
    pub floor: f32,
    /// Gates the engine counts, the finish included.
    pub total: u32,
}

impl Goal {
    /// Lines: `gate|via NAME x0 y0 z0 x1 y1 z1` and `floor Y`.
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

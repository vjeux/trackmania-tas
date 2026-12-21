//! What "closer to the finish" means, from the MAP FILE only.
//!
//! An ordered list of boxes: the checkpoints and the finish as the map places
//! them, plus optional soft `via` boxes. The distance to go is the straight
//! line through the remaining boxes, each leg to the nearest point of the next
//! one. It is optimistic on purpose: it never says a wall is the way round, and
//! never says it is not. No recorded line is read anywhere.

use crate::engine::State;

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

    pub fn advance(&self, mut stage: usize, st: &State) -> usize {
        while let Some(t) = self.targets.get(stage) {
            let done = match t.gate {
                Some(n) => st.cps >= n,
                // A later gate credited means the via no longer matters.
                None => {
                    (0..3).all(|i| st.p[i] >= t.lo[i] && st.p[i] <= t.hi[i])
                        || self.targets[stage..].iter().find_map(|x| x.gate).is_some_and(|n| st.cps >= n)
                }
            };
            if !done {
                break;
            }
            stage += 1;
        }
        stage
    }

    /// (distance to go, speed toward the next target).
    pub fn measure(&self, stage: usize, st: &State) -> (f32, f32) {
        let mut at = st.p;
        let (mut d, mut toward) = (0.0, 0.0);
        for (k, t) in self.targets[stage.min(self.targets.len())..].iter().enumerate() {
            let q: [f32; 3] = std::array::from_fn(|i| at[i].clamp(t.lo[i], t.hi[i]));
            let e: [f32; 3] = std::array::from_fn(|i| q[i] - at[i]);
            let n = (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt();
            if k == 0 && n > 1e-3 {
                toward = (0..3).map(|i| e[i] * st.v[i]).sum::<f32>() / n;
            }
            d += n;
            at = q;
        }
        (d, toward)
    }
}

//! `tmbeam learn --data ROWS [--data ..] [--test ROWS] --goal F --out NET`:
//! what the car could really do from a state, as seconds to the finish, learned
//! from the drives of earlier searches.
//!
//! A search keeps a tree. When some of its cars finish, every state on the way
//! there has a time to the finish that was really driven: its best
//! descendant's. The net fits the LOW side of those times, because a state is
//! worth what its best drive makes of it and not the average one. Walls, the way
//! the car points and where the reactor pushes are in it because the engine
//! drove them; an arrival time for a point that may push any way it likes
//! (`Goal::eta`) knows none of that. A state whose drives all came to nothing
//! says only "not sooner than this", and says it quietly: the search may have
//! dropped it for reasons of its own.

use crate::goal::Goal;
use crate::search::{axis, speed};
use crate::{die, Args, Rng};
use forkoracle::inproc::*;
use std::path::Path;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Row {
    pub q: [f32; 4],
    pub p: [f32; 3],
    pub v: [f32; 3],
    pub w: [f32; 3],
    /// Seconds since the reactor began to feel a surface, -1 = it does not.
    pub age: f32,
    /// Seconds left on the reactor, and of not listening to steering in the air.
    pub left: f32,
    pub mute: f32,
    pub flags: u32,
    pub stage: u32,
    pub tick: u32,
    /// Seconds to the finish of its best drive, INFINITY = none finished.
    pub go: f32,
    /// None finished within this.
    pub least: f32,
}
const WORDS: usize = std::mem::size_of::<Row>() / 4;

impl Row {
    pub fn of(stage: usize, r: &Res, race: i64, tick: usize) -> Row {
        let on = r.flags >> 8 & 3 != 0;
        let secs = |ms: i64| ms as f32 * 0.001;
        Row {
            q: r.q,
            p: r.p,
            v: r.v,
            w: r.w,
            age: if on && r.felt != 0 { secs(race - r.felt as i64).clamp(0.0, 3.0) } else { -1.0 },
            left: if on { secs(r.until as i64 - race).clamp(0.0, 6.0) } else { 0.0 },
            mute: if r.deaf == u32::MAX { 0.0 } else { secs(r.deaf as i64 - race).clamp(0.0, 1.6) },
            flags: r.flags,
            stage: stage as u32,
            tick: tick as u32,
            go: f32::INFINITY,
            least: 0.0,
        }
    }

    fn feats(&self, x: &mut [f32]) {
        let mut i = 0;
        let mut put = |v: f32| {
            x[i] = v;
            i += 1;
        };
        for k in 0..3 {
            put((self.p[k] - [1000.0, 60.0, 900.0][k]) / [600.0, 60.0, 400.0][k]);
            for l in WAVES {
                let (s, c) = (self.p[k] * std::f32::consts::TAU / l).sin_cos();
                put(s);
                put(c);
            }
        }
        let (u, f) = (axis(&self.q, 1), axis(&self.q, 2));
        let dot = |a: &[f32; 3]| (a[0] * self.v[0] + a[1] * self.v[1] + a[2] * self.v[2]) * 0.01;
        for k in 0..3 {
            put(self.v[k] * 0.01);
            put(u[k]);
            put(f[k]);
            put((self.w[k] * 0.2).clamp(-3.0, 3.0));
        }
        put((self.v[0] * self.v[0] + self.v[1] * self.v[1] + self.v[2] * self.v[2]).sqrt() * 0.01);
        put(dot(&u));
        put(dot(&f));
        for s in 0..6 {
            put((self.stage == s) as u8 as f32);
        }
        let (level, kind) = (self.flags >> 8 & 3, self.flags >> 10 & 3);
        put((level == 0) as u8 as f32);
        put((level == 2) as u8 as f32);
        put((level > 0 && kind == 2) as u8 as f32);
        put((self.flags & 15 != 0) as u8 as f32);
        put((self.flags >> 7 & 1) as f32);
        put((self.age >= 0.0) as u8 as f32);
        put(self.age.max(0.0));
        put(self.left / 6.0);
        put(self.mute);
        debug_assert_eq!(i, F);
    }
}

const WAVES: [f32; 7] = [1600.0, 800.0, 400.0, 200.0, 100.0, 50.0, 25.0];
const F: usize = 3 * (1 + 2 * WAVES.len()) + 12 + 3 + 6 + 9;
const SIZES: [usize; 5] = [F, 384, 256, 128, 1];
const LAYERS: usize = SIZES.len() - 1;
/// States a thread takes at a time.
const LOT: usize = 64;

/// Weights of a layer by input, then its biases, layer after layer.
#[derive(Clone)]
pub struct Net {
    t: Vec<f32>,
}

/// Where the weights of layer `l` start, or for the last + 1 the end of them all.
fn start(l: usize) -> usize {
    (0..l).map(|i| (SIZES[i] + 1) * SIZES[i + 1]).sum()
}

/// Where the weights of layer `l` start, and where its biases do.
fn at(l: usize) -> (usize, usize) {
    (start(l), start(l) + SIZES[l] * SIZES[l + 1])
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s = [0.0f32; 16];
    let n = a.len() / 16 * 16;
    for (x, y) in a[..n].chunks_exact(16).zip(b[..n].chunks_exact(16)) {
        for i in 0..16 {
            s[i] += x[i] * y[i];
        }
    }
    s.iter().sum::<f32>() + a[n..].iter().zip(&b[n..]).map(|(x, y)| x * y).sum::<f32>()
}

/// Every layer's output for a lot of states; the hidden ones after the bend.
type Acts = [Vec<f32>; LAYERS + 1];

fn acts() -> Acts {
    std::array::from_fn(|l| vec![0.0; LOT * SIZES[l]])
}

impl Net {
    fn new(rng: &mut Rng) -> Net {
        let mut t = vec![0.0; start(LAYERS)];
        for l in 0..LAYERS {
            let (w, b) = at(l);
            let s = (3.0 / SIZES[l] as f32).sqrt() * if l + 1 == LAYERS { 0.1 } else { 1.4 };
            t[w..b].iter_mut().for_each(|x| *x = (rng.unit() as f32 * 2.0 - 1.0) * s);
        }
        *t.last_mut().unwrap() = 3.0;
        Net { t }
    }

    pub fn load(path: &str) -> Net {
        let b = std::fs::read(path).unwrap_or_else(|e| die(format!("{path}: {e}")));
        let t: Vec<f32> = b.chunks_exact(4).map(|x| f32::from_le_bytes(x.try_into().unwrap())).collect();
        if t.len() != start(LAYERS) {
            die::<()>(format!("{path} is not a net of this shape"));
        }
        Net { t }
    }

    fn save(&self, path: &str) {
        let b: Vec<u8> = self.t.iter().flat_map(|x| x.to_le_bytes()).collect();
        std::fs::write(path, b).unwrap_or_else(die);
    }

    fn forward(&self, n: usize, h: &mut Acts) {
        for l in 0..LAYERS {
            let (a, b) = h.split_at_mut(l + 1);
            let (ni, no) = (SIZES[l], SIZES[l + 1]);
            let (w0, b0) = at(l);
            let (w, bias) = (&self.t[w0..b0], &self.t[b0..b0 + no]);
            for (x, y) in a[l][..n * ni].chunks_exact(ni).zip(b[0][..n * no].chunks_exact_mut(no)) {
                y.copy_from_slice(bias);
                let mut i = 0;
                while i + 4 <= ni {
                    let k = [x[i], x[i + 1], x[i + 2], x[i + 3]];
                    if k != [0.0; 4] {
                        let r = &w[i * no..(i + 4) * no];
                        let (r0, r) = r.split_at(no);
                        let (r1, r) = r.split_at(no);
                        let (r2, r3) = r.split_at(no);
                        for ((((y, a), b), c), d) in y.iter_mut().zip(r0).zip(r1).zip(r2).zip(r3) {
                            *y += k[0] * a + k[1] * b + k[2] * c + k[3] * d;
                        }
                    }
                    i += 4;
                }
                for i in i..ni {
                    y.iter_mut().zip(&w[i * no..(i + 1) * no]).for_each(|(y, a)| *y += x[i] * a);
                }
                if l + 1 < LAYERS {
                    y.iter_mut().for_each(|y| *y = if *y > 0.0 { *y } else { 0.02 * *y });
                }
            }
        }
    }

    /// `d`: how the loss goes with each output. Adds to `g`, laid out as `t`.
    fn backward(&self, n: usize, h: &Acts, d: Vec<f32>, g: &mut [f32]) {
        let mut dy = d;
        for l in (0..LAYERS).rev() {
            let (ni, no) = (SIZES[l], SIZES[l + 1]);
            let (w0, b0) = at(l);
            let mut dx = vec![0.0; if l > 0 { n * ni } else { 0 }];
            for s in 0..n {
                let (x, d) = (&h[l][s * ni..(s + 1) * ni], &dy[s * no..(s + 1) * no]);
                g[b0..b0 + no].iter_mut().zip(d).for_each(|(g, d)| *g += d);
                for i in 0..ni {
                    if x[i] != 0.0 {
                        g[w0 + i * no..w0 + (i + 1) * no].iter_mut().zip(d).for_each(|(g, d)| *g += x[i] * d);
                    }
                    if l > 0 {
                        dx[s * ni + i] = dot(&self.t[w0 + i * no..w0 + (i + 1) * no], d) * if x[i] > 0.0 { 1.0 } else { 0.02 };
                    }
                }
            }
            dy = dx;
        }
    }

    /// Seconds to the finish for each state.
    pub fn go(&self, rows: &[Row]) -> Vec<f32> {
        let mut h = acts();
        let mut out = Vec::with_capacity(rows.len());
        for c in rows.chunks(LOT) {
            for (r, x) in c.iter().zip(h[0].chunks_exact_mut(F)) {
                r.feats(x);
            }
            self.forward(c.len(), &mut h);
            out.extend_from_slice(&h[LAYERS][..c.len()]);
        }
        out
    }

    fn go_all(&self, rows: &[Row], threads: usize) -> Vec<f32> {
        let ch = rows.len().div_ceil(threads).max(1);
        std::thread::scope(|s| rows.chunks(ch).map(|c| s.spawn(move || self.go(c))).collect::<Vec<_>>().into_iter().flat_map(|h| h.join().unwrap()).collect())
    }
}

pub fn write(path: &Path, rows: &[Row]) {
    let b = unsafe { std::slice::from_raw_parts(rows.as_ptr() as *const u8, std::mem::size_of_val(rows)) };
    std::fs::write(path, b).unwrap_or_else(die);
}

pub fn read(path: &str) -> Vec<Row> {
    let b = std::fs::read(path).unwrap_or_else(|e| die(format!("{path}: {e}")));
    let n = b.len() / (4 * WORDS);
    let mut rows = vec![Row::default(); n];
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), rows.as_mut_ptr() as *mut u8, n * 4 * WORDS) };
    rows
}

/// Give each state of a tree the time its best descendant took. `up[i]` is the
/// parent of node i, always before it; `ends` are (node, tick) of the finishes;
/// `last` is the tick the search went on to.
pub fn settle(rows: &mut [Row], up: impl Fn(usize) -> u32, ends: impl Iterator<Item = (u32, usize)>, last: usize) {
    let mut best = vec![usize::MAX; rows.len()];
    for (n, t) in ends {
        if n != NONE {
            best[n as usize] = best[n as usize].min(t);
        }
    }
    for i in (0..rows.len()).rev() {
        let u = up(i);
        if u != NONE {
            best[u as usize] = best[u as usize].min(best[i]);
        }
        let r = &mut rows[i];
        r.go = if best[i] == usize::MAX { f32::INFINITY } else { (best[i] as f32 - r.tick as f32) * 0.01 };
        r.least = (last as f32 - r.tick as f32) * 0.01;
    }
}

pub struct How {
    pub secs: f32,
    /// Stop after this many steps, 0 = only when the time is up.
    pub steps: usize,
    /// States a step.
    pub batch: usize,
    /// How far to the low side: 0.5 would be the average.
    pub low: f32,
    /// What a state that came to nothing counts, against one that finished.
    pub vain: f32,
    pub rate: f32,
    pub threads: usize,
}

/// Fit `net` to `rows` for `h.secs`. Returns the loss of the last round.
pub fn fit(net: &mut Net, rows: &[Row], h: &How, rng: &mut Rng) -> f32 {
    let mut x = vec![0.0f32; rows.len() * F];
    let ch = rows.len().div_ceil(h.threads).max(1);
    std::thread::scope(|s| {
        for (r, x) in rows.chunks(ch).zip(x.chunks_mut(ch * F)) {
            s.spawn(move || r.iter().zip(x.chunks_exact_mut(F)).for_each(|(r, x)| r.feats(x)));
        }
    });
    let mut idx: Vec<u32> = (0..rows.len() as u32).collect();
    let n = net.t.len();
    let (mut m, mut v) = (vec![0.0f32; n], vec![0.0f32; n]);
    let mut gs = vec![vec![0.0f32; n]; h.threads];
    let clock = std::time::Instant::now();
    let (mut step, mut loss) = (0i32, 0.0f32);
    'all: loop {
        for i in (1..idx.len()).rev() {
            idx.swap(i, rng.below(i + 1));
        }
        let (mut sum, mut cnt) = (0.0f64, 0usize);
        for batch in idx.chunks(h.batch) {
            let done = (clock.elapsed().as_secs_f32() / h.secs).max(if h.steps > 0 { step as f32 / h.steps as f32 } else { 0.0 });
            if done >= 1.0 {
                if loss == 0.0 {
                    loss = (sum / cnt.max(1) as f64) as f32;
                }
                break 'all;
            }
            step += 1;
            let part = batch.len().div_ceil(h.threads).max(1);
            let scale = 1.0 / batch.len() as f32;
            let net_ = &*net;
            let x = &x;
            let l: f64 = std::thread::scope(|s| {
                let hs: Vec<_> = batch
                    .chunks(part)
                    .zip(gs.iter_mut())
                    .map(|(ids, g)| {
                        s.spawn(move || {
                            g.fill(0.0);
                            let mut a = acts();
                            let mut sum = 0.0f64;
                            for c in ids.chunks(LOT) {
                                for (k, &i) in c.iter().enumerate() {
                                    a[0][k * F..(k + 1) * F].copy_from_slice(&x[i as usize * F..(i as usize + 1) * F]);
                                }
                                net_.forward(c.len(), &mut a);
                                let d: Vec<f32> = c
                                    .iter()
                                    .zip(&a[LAYERS])
                                    .map(|(&i, &y)| {
                                        let r = &rows[i as usize];
                                        let (e, w) = if r.go.is_finite() {
                                            let e = y - r.go;
                                            (e, if e > 0.0 { 1.0 - h.low } else { h.low })
                                        } else {
                                            ((y - r.least).min(0.0), h.vain)
                                        };
                                        sum += (w * e * e) as f64;
                                        2.0 * w * e * scale
                                    })
                                    .collect();
                                net_.backward(c.len(), &a, d, g);
                            }
                            sum
                        })
                    })
                    .collect();
                hs.into_iter().map(|h| h.join().unwrap()).sum()
            });
            sum += l;
            cnt += batch.len();
            let used = batch.len().div_ceil(part);
            let rate = h.rate * (step as f32 / 200.0).min(1.0) * (0.5 + 0.5 * (std::f32::consts::PI * done).cos()).max(0.01);
            let (b1, b2) = (0.9f32, 0.999f32);
            let (c1, c2) = (1.0 - b1.powi(step), 1.0 - b2.powi(step));
            let cut = n.div_ceil(h.threads);
            let gs = &gs[..used];
            std::thread::scope(|s| {
                for (k, ((t, m), v)) in net.t.chunks_mut(cut).zip(m.chunks_mut(cut)).zip(v.chunks_mut(cut)).enumerate() {
                    s.spawn(move || {
                        let o = k * cut;
                        for i in 0..t.len() {
                            let g: f32 = gs.iter().map(|g| g[o + i]).sum();
                            m[i] = b1 * m[i] + (1.0 - b1) * g;
                            v[i] = b2 * v[i] + (1.0 - b2) * g * g;
                            t[i] -= rate * (m[i] / c1) / ((v[i] / c2).sqrt() + 1e-8);
                        }
                    });
                }
            });
        }
        loss = (sum / cnt as f64) as f32;
    }
    loss
}

/// How well each opinion finds the best states among those of the same age:
/// pairs it puts in the right order, and how many of the best 1 in 200 are in
/// the tenth it likes most.
fn judge(net: &Net, g: &Goal, rows: &[Row], threads: usize) {
    let v = net.go_all(rows, threads);
    let etas = [(50.0, 180.0), (90.0, 220.0), (160.0, 260.0)];
    let score = |i: usize, q: usize| -> f32 {
        let r = &rows[i];
        match q {
            0 => v[i],
            4 => {
                let s = Res { v: r.v, ..Res::default() };
                g.distance(r.stage as usize, &r.p) - 1.6 * speed(&s)
            }
            q => g.eta(r.stage as usize, &r.p, &r.v, etas[q - 1].0, etas[q - 1].1),
        }
    };
    let mut ages: std::collections::BTreeMap<u32, Vec<usize>> = Default::default();
    rows.iter().enumerate().filter(|(_, r)| r.go.is_finite()).for_each(|(i, r)| ages.entry(r.tick).or_default().push(i));
    let mut rng = Rng::new(5);
    let mut tot = [[0.0f32; 2]; 5];
    let mut n = 0;
    println!("  time      states  best to go | right order, best ones kept: the net | push 50, 90, 160 | distance");
    for (t, ids) in ages.iter().filter(|(_, v)| v.len() >= 400) {
        let sc: Vec<Vec<f32>> = (0..5).map(|q| ids.iter().map(|&i| score(i, q)).collect()).collect();
        let mut pairs = Vec::new();
        for _ in 0..20000 {
            let (a, b) = (rng.below(ids.len()), rng.below(ids.len()));
            if rows[ids[a]].go + 0.05 < rows[ids[b]].go {
                pairs.push((a, b));
            }
        }
        let mut by: Vec<usize> = (0..ids.len()).collect();
        by.sort_by(|&a, &b| rows[ids[a]].go.total_cmp(&rows[ids[b]].go));
        let best = &by[..ids.len().div_ceil(200)];
        let mut line = String::new();
        for q in 0..5 {
            let right = pairs.iter().filter(|(a, b)| sc[q][*a] < sc[q][*b]).count() as f32 / pairs.len().max(1) as f32;
            let mut o: Vec<f32> = sc[q].clone();
            o.sort_by(f32::total_cmp);
            let bar = o[ids.len() / 10];
            let kept = best.iter().filter(|&&a| sc[q][a] <= bar).count() as f32 / best.len() as f32;
            tot[q][0] += right;
            tot[q][1] += kept;
            line += &format!(" {:3.0}% {:3.0}% |", right * 100.0, kept * 100.0);
        }
        n += 1;
        if n % 5 == 0 {
            println!("  {:5.2} s {:7}  {:6.2} s |{line}", *t as f32 / 100.0, ids.len(), rows[ids[by[0]]].go);
        }
    }
    println!("  all: {}", tot.iter().map(|t| format!("{:3.0}% {:3.0}%", 100.0 * t[0] / n.max(1) as f32, 100.0 * t[1] / n.max(1) as f32)).collect::<Vec<_>>().join(" | "));
}

pub fn run(a: &Args) {
    let g = Goal::load(a.need("--goal")).unwrap_or_else(die);
    let mut rng = Rng::new(a.num("--seed", 1));
    let mut rows: Vec<Row> = Vec::new();
    for d in a.all("--data") {
        let mut r = read(d);
        r.retain(|r| r.p.iter().chain(&r.v).chain(&r.w).all(|x| x.is_finite()));
        println!("{d}: {} states, {} on the way to a finish", r.len(), r.iter().filter(|r| r.go.is_finite()).count());
        rows.append(&mut r);
    }
    let mut net = a.get("--net").map(Net::load).unwrap_or_else(|| Net::new(&mut rng));
    let h = How { secs: a.num("--secs", 60.0), steps: a.num("--steps", 0), batch: a.num("--batch", 8192), low: a.num("--low", 0.1), vain: a.num("--vain", 0.03), rate: a.num("--rate", 0.001), threads: a.num("--threads", 36) };
    let l = fit(&mut net, &rows, &h, &mut rng);
    println!("fitted {} states for {:.0} s, loss {l:.4}", rows.len(), h.secs);
    net.save(a.need("--out"));
    for t in a.all("--test") {
        println!("{t}, which it has not seen:");
        judge(&net, &g, &read(t), h.threads);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_is_the_slope() {
        let mut rng = Rng::new(3);
        let mut net = Net::new(&mut rng);
        let row = Row { q: [0.9, 0.1, 0.3, 0.2], p: [700.0, 90.0, 1000.0], v: [40.0, -5.0, 60.0], w: [1.0, 2.0, -1.0], age: 0.4, left: 3.0, flags: 0x900, stage: 2, ..Row::default() };
        let mut h = acts();
        row.feats(&mut h[0][..F]);
        net.forward(1, &mut h);
        let mut g = vec![0.0; net.t.len()];
        net.backward(1, &h, vec![1.0], &mut g);
        for l in 0..LAYERS {
            let (w, b) = at(l);
            // the weight that matters most in the layer, and a bias
            for i in [(w..b).max_by(|&i, &j| g[i].abs().total_cmp(&g[j].abs())).unwrap(), (b..start(l + 1)).max_by(|&i, &j| g[i].abs().total_cmp(&g[j].abs())).unwrap()] {
                let (old, e) = (net.t[i], 1e-2);
                net.t[i] = old + e;
                let up = net.go(&[row])[0];
                net.t[i] = old - e;
                let down = net.go(&[row])[0];
                net.t[i] = old;
                let slope = (up - down) / (2.0 * e);
                assert!((slope - g[i]).abs() < 0.03 * g[i].abs().max(0.05), "layer {l}: {slope} {}", g[i]);
            }
        }
    }

    #[test]
    fn a_state_gets_its_best_descendant() {
        let mut rows: Vec<Row> = [10, 20, 20, 30].iter().map(|&t| Row { tick: t, ..Row::default() }).collect();
        let up = [NONE, 0, 0, 1];
        settle(&mut rows, |i| up[i], [(3u32, 45usize), (2, 40)].into_iter(), 60);
        assert!(rows.iter().zip([0.3, 0.25, 0.2, 0.15]).all(|(r, x)| (r.go - x).abs() < 1e-5), "{rows:?}");
        settle(&mut rows, |i| up[i], [(3u32, 45usize)].into_iter(), 60);
        assert_eq!(rows[2].go, f32::INFINITY);
        assert!((rows[2].least - 0.4).abs() < 1e-5);
    }

    #[test]
    fn learns_the_low_side() {
        let mut rng = Rng::new(4);
        // Along x at 50 m/s, 0 to 3 s from the end; half the drives waste a second.
        let rows: Vec<Row> = (0..20000).map(|_| { let x = rng.unit() as f32 * 150.0; Row { q: [1.0, 0.0, 0.0, 0.0], p: [900.0 + x, 60.0, 900.0], v: [50.0, 0.0, 0.0], go: (150.0 - x) / 50.0 + (rng.below(2)) as f32, ..Row::default() } }).collect();
        let mut net = Net::new(&mut rng);
        fit(&mut net, &rows, &How { secs: 300.0, steps: 1500, batch: 512, low: 0.02, vain: 0.0, rate: 0.001, threads: 4 }, &mut rng);
        let y = net.go(&[rows[0], Row { p: [975.0, 60.0, 900.0], ..rows[0] }]);
        assert!((y[1] - 1.5).abs() < 0.25, "{}", y[1]);
    }
}

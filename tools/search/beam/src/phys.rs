//! `tmbeam phys --tape G.Ghost.Gbx`: what a reactor does to the car, measured.
//!
//! Random inputs from states along a run, traced every tick. The acceleration
//! is split along the car's own axes, by reactor level and type, in the air and
//! on the ground, with gravity and drag taken from the same data.

use crate::search::{axis, speed, Macros};
use crate::{die, Args, Rng};
use forkoracle::inproc::*;
use std::collections::BTreeMap;

pub fn load(path: &str, from: usize) -> Vec<u32> {
    let i = tmsearch::tape::Patcher::build(path).unwrap_or_else(die).template;
    (from..i.len()).map(|t| pack(i.steer[t], i.gas[t], i.brake[t])).collect()
}

#[derive(Default, Clone, Copy)]
struct Acc {
    n: f64,
    s: [f64; 3],
    q: [f64; 3],
}
impl Acc {
    fn add(&mut self, x: [f32; 3]) {
        self.n += 1.0;
        for i in 0..3 {
            self.s[i] += x[i] as f64;
            self.q[i] += (x[i] as f64).powi(2);
        }
    }
    fn show(&self) -> String {
        (0..3).map(|i| {
            let m = self.s[i] / self.n;
            format!("{:7.2} ±{:5.2}", m, (self.q[i] / self.n - m * m).max(0.0).sqrt())
        }).collect::<Vec<_>>().join("  ")
    }
}

pub fn run(a: &Args) {
    let mut p = crate::pool(a, 4000);
    let from = p.from;
    let tape = load(a.need("--tape"), from);
    let end: usize = a.num("--end", 1300);
    let every = 20;
    p.acts()[..tape.len()].copy_from_slice(&tape);
    let jobs: Vec<Job> = (1..end / every).map(|i| Job { parent: NONE, out: i as u32, from: from as u32, n: (i * every) as u32, acts: 0, trace: NONE, ..Job::NEW }).collect();
    let at = p.run(&jobs);
    let m = Macros::new(10, 0, 1);
    let (drives, steps) = (260usize, 6usize);
    let mut rng = Rng::new(5);
    let base = tape.len();
    let len = steps * 10;
    let mut jobs = Vec::new();
    for (i, r) in at.iter().enumerate() {
        if r.flags & OK == 0 || r.finish != u32::MAX {
            continue;
        }
        for _ in 0..drives {
            let j = jobs.len();
            for s in 0..steps {
                let x = &m.list[rng.below(20)];
                p.acts()[base + j * len + s * 10..base + j * len + s * 10 + 10].copy_from_slice(x);
            }
            jobs.push(Job { parent: i as u32 + 1, out: NONE, from: (from + (i + 1) * every) as u32, n: len as u32, acts: (base + j * len) as u32, trace: (j * len) as u32, ..Job::NEW });
        }
    }
    let res = p.run(&jobs);
    let acts: Vec<u32> = p.acts()[base..base + jobs.len() * len].to_vec();
    let tr = p.trace();
    let dot = |a: &[f32; 3], b: &[f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let left = |q: &[f32; 4]| -> [f32; 3] { let [w, x, y, z] = *q; [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)] };
    let (g, k) = (a.num("--g", 25.0f32), a.num("--drag", 0.0f32));
    let mut free = Acc::default();
    let mut dragv: BTreeMap<i32, Acc> = BTreeMap::new();
    let mut force: BTreeMap<String, Acc> = BTreeMap::new();
    let mut byin: BTreeMap<String, Acc> = BTreeMap::new();
    let mut spin: BTreeMap<String, Acc> = BTreeMap::new();
    let mut hover: BTreeMap<String, Acc> = BTreeMap::new();
    let mut fast: BTreeMap<String, Acc> = BTreeMap::new();
    let mut law: BTreeMap<(i32, i32, u32), Acc> = BTreeMap::new();
    let flat: Vec<f32> = a.get("--flat").map(|s| s.split(',').map(|x| x.parse().unwrap_or_else(|_| die("--flat y,x0,x1,z0,z1"))).collect()).unwrap_or_default();
    for j in 0..jobs.len() {
        let n = res[j].ticks as usize;
        for t in 1..n {
            let (b, c) = (&tr[j * len + t - 1], &tr[j * len + t]);
            let (lv, ty, wheels, gnd) = (b.flags >> 8 & 3, b.flags >> 10 & 3, b.flags & 15, b.flags >> 4 & 1);
            let ac: [f32; 3] = std::array::from_fn(|i| (c.v[i] - b.v[i]) * 100.0);
            let mag = dot(&ac, &ac).sqrt();
            if mag > 200.0 || (c.flags & 15 != wheels) {
                continue; // an impact or a take-off, not a force
            }
            let sp = speed(b);
            let air = wheels == 0 && gnd == 0;
            if lv == 0 && air {
                free.add(ac);
                dragv.entry((sp / 25.0) as i32).or_default().add([if sp > 1.0 { (dot(&ac, &b.v) + g * b.v[1]) / sp } else { 0.0 }, sp, ac[1]]);
            }
            let rest: [f32; 3] = std::array::from_fn(|i| ac[i] + if i == 1 { g } else { 0.0 } + k * sp * b.v[i]);
            let body = [dot(&rest, &left(&b.q)), dot(&rest, &axis(&b.q, 1)), dot(&rest, &axis(&b.q, 2))];
            let place = if air { "air" } else if wheels == 15 { "4 wheels" } else { "touching" };
            force.entry(format!("r{lv}{ty} {place:8}")).or_default().add(body);
            let u = acts[j * len + t];
            let inp = format!("gas {} brake {} steer {:4}", u >> 8 & 1, u >> 9 & 1, u as u8 as i8);
            if flat.len() == 5 && wheels == 0 && lv > 0 && axis(&b.q, 1)[1] > 0.95 && b.p[0] > flat[1] && b.p[0] < flat[2] && b.p[2] > flat[3] && b.p[2] < flat[4] {
                law.entry(((b.p[1] - flat[0]).floor() as i32, (b.v[1] / 6.0).round() as i32, u >> 8 & 3)).or_default().add(body);
            }
            // Wheels off, upright: the push against the height over the ground.
            if wheels == 0 && lv > 0 && axis(&b.q, 1)[1] > 0.85 {
                let pedal = ["none", "gas", "brake", "both"][(u >> 8 & 3) as usize];
                let d = -1.0f32; // the server keeps no ground distance
                let h = if d < 0.0 { "none under".to_string() } else if d < 3.0 { format!("{:4.2}", (d * 4.0).floor() / 4.0) } else { format!("{:4.0}", (d / 3.0).floor() * 3.0) };
                hover.entry(format!("r{lv}{ty} gm{} {pedal:5} height {h}", b.flags >> 5 & 1)).or_default().add(body);
                if u >> 8 & 3 == 1 && b.flags >> 5 & 1 == 1 {
                    fast.entry(format!("r{lv}{ty} gas, ground mode, {:3.0} km/h", (sp * 3.6 / 50.0).floor() * 50.0)).or_default().add(body);
                }
            }
            if air && lv > 0 {
                byin.entry(format!("r{lv}{ty} {inp}")).or_default().add(body);
                if t % 10 >= 7 {
                    let w = [dot(&b.w, &left(&b.q)), dot(&b.w, &axis(&b.q, 1)), dot(&b.w, &axis(&b.q, 2))];
                    spin.entry(format!("r{lv}{ty} {inp}")).or_default().add(w);
                }
            }
        }
    }
    for ((h, vy, ped), x) in law.iter().filter(|(_, x)| x.n >= 20.0) {
        println!("   {h:3} m over the platform, vy {:4}, {:5}  {}  n {}", vy * 6, ["none", "gas", "brake", "both"][*ped as usize], x.show(), x.n);
    }
    if !flat.is_empty() {
        return;
    }
    println!("wheels off the ground, upright, reactor on: push along left / up / forward, by height");
    for (s, x) in hover.iter().chain(&fast) {
        if x.n >= 30.0 {
            println!("   {s}  {}  n {}", x.show(), x.n);
        }
    }
    if a.get("--all").is_none() {
        return;
    }
    println!("no reactor, airborne: world acceleration {}  (n {})", free.show(), free.n);
    for (s, x) in &dragv {
        println!("   {:4} m/s: along the motion, gravity removed {:7.2}; speed {:.0}; n {}", s * 25, x.s[0] / x.n, x.s[1] / x.n, x.n);
    }
    println!("acceleration without gravity along left / up / forward:");
    for (s, x) in &force {
        println!("   {s}  {}  n {}", x.show(), x.n);
    }
    println!("airborne with a reactor, by input:");
    for (s, x) in &byin {
        println!("   {s}  {}  n {}", x.show(), x.n);
    }
    println!("turn rate rad/s about left (pitch) / up (yaw) / forward (roll), by input:");
    for (s, x) in &spin {
        println!("   {s}  {}  n {}", x.show(), x.n);
    }
}

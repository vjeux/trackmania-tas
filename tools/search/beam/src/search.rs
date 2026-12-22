//! The beam, on in-process savestates. Every state in the population is at the
//! SAME race time, so "better" is only about where the car is and where it is
//! going.
//!
//! Selection is by CELL first and score second. A beam that keeps the N best by
//! distance keeps N copies of one idea and loses the route that starts slower;
//! a cell is (gates, place, direction, speed, attitude, reactor) and holds at
//! most `--cap` survivors. Several scores share the population, so no single
//! opinion of "ahead" decides which routes live.
//!
//! Children are simulated WITHOUT being saved, the survivors are simulated once
//! more and saved, and the two answers must agree bit for bit.

use crate::goal::Goal;
use crate::{die, Args, Rng};
use forkoracle::inproc::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct Macros {
    pub k: usize,
    pub list: Vec<Vec<u32>>,
    consts: usize,
    /// The constant macro that holds what this one ends on.
    hold: Vec<usize>,
}

impl Macros {
    pub fn new(k: usize, extra: usize, seed: u64) -> Macros {
        let mut list: Vec<Vec<u32>> = Vec::new();
        for (g, b) in [(true, false), (true, true), (false, false), (false, true)] {
            for s in [-127i8, -64, 0, 64, 127] {
                list.push(vec![pack(s, g, b); k]);
            }
        }
        let consts = list.len();
        let mut hold: Vec<usize> = (0..consts).collect();
        let mut rng = Rng::new(seed ^ 0xabcd);
        while k > 1 && list.len() < consts + extra {
            let (a, b, cut) = (rng.below(consts), rng.below(consts), 1 + rng.below(k - 1));
            if a != b {
                list.push((0..k).map(|t| list[if t < cut { a } else { b }][0]).collect());
                hold.push(b);
            }
        }
        Macros { k, list, consts, hold }
    }

    fn sample(&self, rng: &mut Rng, r: &Res) -> usize {
        if self.list.len() > self.consts && rng.unit() < 0.35 {
            return self.consts + rng.below(self.list.len() - self.consts);
        }
        let grounded = r.flags & 15 != 0 && (r.flags >> 8) & 3 == 0;
        let x = rng.unit();
        let pedal = if !grounded { rng.below(4) } else if x < 0.76 { 0 } else if x < 0.88 { 1 } else if x < 0.94 { 2 } else { 3 };
        pedal * 5 + [0, 0, 0, 1, 2, 2, 2, 3, 4, 4, 4][rng.below(11)]
    }
}

pub fn axis(q: &[f32; 4], k: usize) -> [f32; 3] {
    let [w, x, y, z] = *q;
    match k {
        1 => [2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)],
        _ => [2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)],
    }
}

pub fn speed(r: &Res) -> f32 {
    (r.v[0] * r.v[0] + r.v[1] * r.v[1] + r.v[2] * r.v[2]).sqrt()
}

type Cell = (u8, i16, i16, i16, u16, u8, u16, u8);

fn cell_of(stage: usize, r: &Res, size: f32, fine: u32) -> Cell {
    // `fine` halves every bin: the coarse cells keep different ideas apart, the
    // finer ones fill the rest of the population with variants of them.
    let z = (1 << fine) as f32;
    let size = size / z;
    let f = |x: f32, w: f32| (x / w).floor().clamp(-30000.0, 30000.0) as i16;
    let sp = speed(r);
    let hv = if sp < 4.0 {
        0
    } else {
        let h = ((r.v[2].atan2(r.v[0]) / std::f32::consts::TAU + 0.5) * 16.0 * z) as u16;
        1 + h + (16 * z as u16 + 1) * if r.v[1] > 6.0 { 2 } else { (r.v[1] < -6.0) as u16 }
    };
    let (u, fw) = (axis(&r.q, 1), axis(&r.q, 2));
    let dot = |a: &[f32; 3]| a[0] * r.v[0] + a[1] * r.v[1] + a[2] * r.v[2];
    // How fast the belly closes on what is under it: what the push of a reactor
    // near a surface is proportional to (`tmbeam lab`).
    let closing = if r.flags & 15 == 0 { (-dot(&u) / 5.0 * z).floor().clamp(-20.0, 40.0) as i32 + 21 } else { 0 };
    let along = if sp < 4.0 { 1.0 } else { dot(&fw) / sp };
    let slip = if along > 0.96 { 3 } else if along > 0.75 { 2 } else { (along > 0.0) as u16 };
    let tilt = if u[1] > 0.9 { 3 } else if u[1] > 0.5 { 2 } else { (u[1] > -0.5) as u16 };
    (stage as u8, f(r.p[0], size), f(r.p[1], size * 0.5), f(r.p[2], size), hv, (sp * z / 6.0) as u8, closing as u16 * 16 + slip * 4 + tilt, ((r.flags >> 8) & 15) as u8 * 2 + (r.flags & 15 == 0) as u8)
}

fn bits(r: &Res) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for x in r.q.iter().chain(&r.p).chain(&r.v).chain(&r.w).map(|x| x.to_bits()).chain([r.cps, r.flags & 0xfff]) {
        h = (h ^ x as u64).wrapping_mul(0x100_0000_01b3).rotate_left(23);
    }
    h
}

struct Live {
    slot: u32,
    node: u32,
    stage: usize,
    r: Res,
    hold: usize,
}

pub struct Finish {
    pub tick: usize,
    pub tape: Vec<u32>,
}

pub struct Cfg {
    pub width: usize,
    pub branch: usize,
    pub ticks: usize,
    pub cell: f32,
    pub cap: usize,
    pub limit: f32,
    pub seed: u64,
    pub extra: usize,
    /// Keep only cars with this reactor type once they have one (0 = any).
    pub only: u32,
    /// Steps a cell stays open after it is first reached, beyond the time the
    /// car needs to cross it.
    pub grace: usize,
}

const SCORES: usize = 4;

pub fn beam(p: &mut Pool, g: &Goal, c: &Cfg) -> Vec<Finish> {
    let m = Macros::new(c.ticks, c.extra, c.seed);
    let k = c.ticks;
    for (i, x) in m.list.iter().enumerate() {
        p.acts()[i * k..(i + 1) * k].copy_from_slice(x);
    }
    p.set_floor(g.floor);
    p.set_total(g.total);
    let mut rng = Rng::new(c.seed);
    // The tree of survivors: (parent, macro). A tape is a walk to the root.
    let mut tree: Vec<(u32, u16)> = Vec::new();
    let tape_of = |tree: &Vec<(u32, u16)>, mut n: u32, last: usize| -> Vec<u32> {
        let mut ms = vec![last];
        while n != NONE {
            ms.push(tree[n as usize].1 as usize);
            n = tree[n as usize].0;
        }
        ms.iter().rev().flat_map(|&i| m.list[i].clone()).collect()
    };
    let mut pop: Vec<Live> = vec![Live { slot: NONE, node: NONE, stage: 0, r: Res::default(), hold: 2 }];
    let mut fin: Vec<Finish> = Vec::new();
    // EVERY SITUATION ANY SURVIVOR WAS EVER IN, and when. The population moves
    // in step, so a car that comes to a closed cell is the same car, later: with
    // this the beam is a shortest-time search over cells and not a race between
    // copies of one idea at different delays.
    let mut closed: HashMap<Cell, usize> = HashMap::new();
    let (mut runs, mut checked, mut differ, mut lost) = (0usize, 0usize, 0usize, 0usize);
    let t0 = std::time::Instant::now();
    let steps = (c.limit * 100.0 / k as f32) as usize;
    for step in 0..steps {
        let now = step * k;
        let from = (p.from + now) as u32;
        let branch = (c.width * c.branch / pop.len().max(1)).clamp(c.branch, 200).min(m.list.len());
        let mut jobs: Vec<Job> = Vec::with_capacity(pop.len() * branch);
        let mut who: Vec<(u32, u16)> = Vec::with_capacity(pop.len() * branch);
        for (i, l) in pop.iter().enumerate() {
            let mut tried = HashSet::with_capacity(branch);
            for b in 0..branch {
                let a = if b == 0 { l.hold } else { m.sample(&mut rng, &l.r) };
                if tried.insert(a) {
                    jobs.push(Job { parent: l.slot, out: NONE, from, n: k as u32, acts: (a * k) as u32, trace: NONE, pose: NONE });
                    who.push((i as u32, a as u16));
                }
            }
        }
        let res = p.run(&jobs);
        runs += jobs.len();
        // Score in parallel: place, and where the present motion leads.
        let n = res.len();
        let mut info: Vec<Option<(usize, Cell, [f32; SCORES])>> = vec![None; n];
        let nt = 40;
        let ch = n.div_ceil(nt);
        std::thread::scope(|s| {
            for (t, out) in info.chunks_mut(ch).enumerate() {
                let (res, who, pop, closed) = (&res, &who, &pop, &closed);
                s.spawn(move || {
                    for (i, o) in out.iter_mut().enumerate() {
                        let i = t * ch + i;
                        let r = &res[i];
                        if r.flags & OK == 0 || r.flags & (FELL | ENDED) != 0 || r.finish != u32::MAX || !r.p.iter().all(|x| x.is_finite()) || (c.only != 0 && (r.flags >> 8) & 3 != 0 && (r.flags >> 10) & 3 != c.only) {
                            continue;
                        }
                        let par = &pop[who[i].0 as usize];
                        let stage = g.advance(par.stage, r.cps, &r.p);
                        let cell = cell_of(stage, r, c.cell, 0);
                        let cross = (c.cell / (speed(r).max(1.0) * k as f32 * 0.01)).ceil().min(12.0) as usize;
                        if closed.get(&cell).is_some_and(|&first| step > first + c.grace + cross) {
                            continue;
                        }
                        let dt = k as f32 * 0.01;
                        let a: [f32; 3] = std::array::from_fn(|j| ((r.v[j] - par.r.v[j]) / dt).clamp(-100.0, 100.0));
                        let d = g.distance(stage, &r.p);
                        *o = Some((stage, cell, [d, g.ahead(stage, &r.p, &r.v, &a, 0.5), g.ahead(stage, &r.p, &r.v, &a, 1.2), d - 1.6 * speed(r)]));
                    }
                });
            }
        });
        for (i, r) in res.iter().enumerate() {
            if r.flags & OK == 0 {
                lost += 1;
            } else if r.finish != u32::MAX {
                let tick = now + r.finish as usize;
                fin.push(Finish { tick, tape: tape_of(&tree, pop[who[i].0 as usize].node, who[i].1 as usize) });
            }
        }
        if !fin.is_empty() {
            break; // every later step is a later finish
        }
        let mut order: Vec<Vec<u32>> = (0..SCORES).map(|_| Vec::new()).collect();
        std::thread::scope(|s| {
            for (q, o) in order.iter_mut().enumerate() {
                let info = &info;
                s.spawn(move || {
                    let mut v: Vec<u32> = (0..n as u32).filter(|&i| info[i as usize].is_some()).collect();
                    v.sort_unstable_by(|&a, &b| info[a as usize].unwrap().2[q].total_cmp(&info[b as usize].unwrap().2[q]));
                    *o = v;
                });
            }
        });
        let alive = order[0].len();
        if alive == 0 {
            println!("  the population died at {:.2} s", now as f32 / 100.0);
            break;
        }
        let mut seen: HashSet<u64> = HashSet::new();
        let mut pick: Vec<u32> = Vec::with_capacity(c.width);
        let mut out = vec![false; n]; // picked, or a copy of something picked
        let mut ncells = 0;
        for fine in 0..5 {
            let cell = |i: usize| cell_of(info[i].unwrap().0, &res[i], c.cell, fine);
            let mut taken: HashMap<Cell, usize> = HashMap::new();
            for &i in &pick {
                *taken.entry(cell(i as usize)).or_default() += 1;
            }
            let mut used = out.clone();
            let mut at = [0usize; SCORES];
            loop {
                let before = pick.len();
                for q in 0..SCORES {
                    while at[q] < order[q].len() && pick.len() < c.width {
                        let i = order[q][at[q]] as usize;
                        at[q] += 1;
                        if used[i] {
                            continue;
                        }
                        used[i] = true;
                        let e = taken.entry(cell(i)).or_default();
                        if *e >= c.cap {
                            continue;
                        }
                        out[i] = true;
                        if !seen.insert(bits(&res[i])) {
                            continue;
                        }
                        *e += 1;
                        pick.push(i as u32);
                        break;
                    }
                }
                if pick.len() == before {
                    break;
                }
            }
            if fine == 0 {
                ncells = taken.len();
            }
            if pick.len() >= c.width {
                break;
            }
        }
        for &i in &pick {
            closed.entry(info[i as usize].unwrap().1).or_insert(step);
        }
        // Once more, saved: the other bank of slots.
        let bank = ((step + 1) % 2 * c.width) as u32;
        let keep: Vec<Job> = pick.iter().enumerate().map(|(s, &i)| Job { out: bank + s as u32, ..jobs[i as usize] }).collect();
        let again = p.run(&keep);
        let mut next = Vec::with_capacity(pick.len());
        for (s, &i) in pick.iter().enumerate() {
            let i = i as usize;
            checked += 1;
            if again[s].flags & OK == 0 || bits(&again[s]) != bits(&res[i]) {
                differ += 1;
                continue;
            }
            let (pi, a) = who[i];
            tree.push((pop[pi as usize].node, a));
            next.push(Live { slot: bank + s as u32, node: tree.len() as u32 - 1, stage: info[i].unwrap().0, r: res[i], hold: m.hold[a as usize] });
        }
        if (now + k) % 50 < k {
            let lead: Vec<String> = (0..SCORES - 1)
                .map(|q| {
                    let i = order[q][0] as usize;
                    let r = &res[i];
                    format!("[{}] {:.0} m ({:.0} {:.0} {:.0}) {:.0} km/h r{}{}", info[i].unwrap().0, info[i].unwrap().2[0], r.p[0], r.p[1], r.p[2], speed(r) * 3.6, (r.flags >> 8) & 3, (r.flags >> 10) & 3)
                })
                .collect();
            println!("  {:5.2} s {:7} tried {:6} open {:6} in {:5} cells kept  {}  [{:.0} s]", (now + k) as f32 / 100.0, jobs.len(), alive, pick.len(), ncells, lead.join(" | "), t0.elapsed().as_secs_f32());
        }
        pop = next;
    }
    fin.sort_by_key(|f| f.tick);
    println!(
        "  {} finishes, best {}; {:.1} M branches in {:.0} s = {:.0}/s; {} survivors simulated twice, {} differ; {} lost, {} workers died",
        fin.len(), fin.first().map(|f| format!("tick {}", f.tick)).unwrap_or("none".into()), runs as f64 / 1e6, t0.elapsed().as_secs_f32(),
        runs as f64 / t0.elapsed().as_secs_f64(), checked, differ, lost, p.deaths()
    );
    fin
}

/// Write tapes as ghosts and ask the PLAIN server. (time ms, file) best first.
pub fn certify(a: &Args, tapes: &[Vec<u32>], from: usize, out: &Path, tag: &str) -> Vec<(i64, PathBuf)> {
    let p = tmsearch::tape::Patcher::build(a.need("--template")).unwrap_or_else(die);
    std::fs::create_dir_all(out).unwrap_or_else(die);
    let paths: Vec<PathBuf> = tapes
        .iter()
        .enumerate()
        .map(|(n, tape)| {
            let mut i = p.template.clone();
            for t in from..i.len() {
                let x = tape.get(t - from).copied().unwrap_or(pack(0, false, false));
                (i.steer[t], i.gas[t], i.brake[t]) = (x as u8 as i8, x >> 8 & 1 != 0, x >> 9 & 1 != 0);
            }
            let q = out.join(format!("{tag}-{n:03}.Ghost.Gbx"));
            std::fs::write(&q, p.file(&i)).unwrap_or_else(die);
            q
        })
        .collect();
    let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
    let server = a.get("--server").map(String::from).or(std::env::var("TM_SERVER").ok()).unwrap_or_else(|| die("TM_SERVER"));
    let r = ghost::oracle::validate_many(Path::new(&server), &refs, ghost::oracle::MapsMode::One(Path::new(a.need("--map"))), tag).unwrap_or_else(die);
    let mut v: Vec<(i64, PathBuf)> = r.iter().filter_map(|x| x.time_ms.map(|t| (t, out.join(&x.file)))).collect();
    v.sort();
    println!("plain server: {} of {} files finish{}", v.len(), paths.len(), v.first().map(|b| format!(", best {}.{:03}  {}", b.0 / 1000, b.0 % 1000, b.1.display())).unwrap_or_default());
    v
}

pub fn run(a: &Args) {
    let g = Goal::load(a.need("--goal")).unwrap_or_else(die);
    let c = Cfg {
        width: a.num("--width", 12000),
        branch: a.num("--branch", 24),
        ticks: a.num("--ticks", 10),
        cell: a.num("--cell", 12.0),
        cap: a.num("--cap", 2),
        limit: a.num("--limit", 18.0),
        seed: a.num("--seed", 1),
        extra: a.num("--extra", 236),
        only: a.num("--only", 0),
        grace: a.num("--grace", 1),
    };
    let mut p = crate::pool(a, 2 * c.width);
    let f = beam(&mut p, &g, &c);
    let from = p.from;
    drop(p);
    let mut seen = HashSet::new();
    let tapes: Vec<Vec<u32>> = f.into_iter().map(|f| f.tape).filter(|t| seen.insert(t.clone())).take(a.num("--keep", 200)).collect();
    if !tapes.is_empty() {
        certify(a, &tapes, from, Path::new(a.need("--out")), &format!("w{}", c.seed));
    }
}

/// `tmbeam rewrite --tape A.Ghost.Gbx --template T --out DIR --tag X`: the
/// inputs of one of our own runs in another container, judged by the plain
/// server.
pub fn rewrite(a: &Args) {
    let from = a.num("--from", 0usize);
    let tape = crate::phys::load(a.need("--tape"), from);
    certify(a, &[tape], from, Path::new(a.need("--out")), a.need("--tag"));
}

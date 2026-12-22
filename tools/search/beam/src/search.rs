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
use crate::line::Line;
use crate::{die, Args, Rng};
use forkoracle::inproc::*;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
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
        // Gas is most of every fast drive, more so with the wheels down.
        let gas = if r.flags & 15 != 0 { 0.74 } else { 0.55 };
        let x = rng.unit();
        let pedal = if x < gas { 0 } else { 1 + rng.below(3) };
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

type Cell = u64;

/// Cells are mixed already; hashing them again is most of the selection time.
#[derive(Default)]
pub struct Ready(u64);
impl Hasher for Ready {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {
        unreachable!()
    }
    fn write_u64(&mut self, x: u64) {
        self.0 = x
    }
}
type Map<V> = HashMap<u64, V, BuildHasherDefault<Ready>>;

fn cell_of(stage: usize, r: &Res, size: f32, fine: u32, race: i64) -> Cell {
    // Where the reactor is in its 0.7 s of full push near a surface: a car with
    // a fresh one and a car with a spent one are not in the same situation.
    let burst = if r.felt == 0 || (r.flags >> 8) & 3 == 0 { 0u64 } else { match race - r.felt as i64 { ..=300 => 1, 301..=700 => 2, 701..=1100 => 3, _ => 4 } };
    let mute = if r.deaf == u32::MAX { 0u64 } else { ((r.deaf as i64 - race).clamp(0, 1600) as u64).div_ceil(500) };
    let life = if (r.flags >> 8) & 3 == 0 { 0u64 } else { 1 + ((r.until as i64 - race).clamp(0, 4000) / 2001) as u64 };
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
    let mut h = 0x9E37_79B9_7F4A_7C15u64;
    for x in [stage as u64, f(r.p[0], size) as u16 as u64, f(r.p[1], size * 0.5) as u16 as u64, f(r.p[2], size) as u16 as u64, hv as u64, (sp * z / 6.0) as u64, closing as u64 * 16 + (slip * 4 + tilt) as u64, ((r.flags >> 8) & 15) as u64 * 2 + (r.flags & 15 == 0) as u64, burst * 2 + (r.flags >> 7 & 1) as u64, mute * 4 + life] {
        h = (h ^ x).wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 32;
    }
    h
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
    pub closed: bool,
    /// (push m/s2, top speed m/s) of each arrival-time score; the last score is
    /// always the distance less a bonus for speed.
    pub etas: Vec<(f32, f32)>,
    /// Start from this state of a run instead of the start line.
    pub prefix: Vec<u32>,
    pub quiet: bool,
    /// Runs of ours to be ahead of, and the pushes a car may join them with.
    pub lines: Vec<std::sync::Arc<Line>>,
    pub joins: Vec<f32>,
}

const MAX_SCORES: usize = 6;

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
        c.prefix.iter().copied().chain(ms.iter().rev().flat_map(|&i| m.list[i].clone())).collect()
    };
    let joins = if c.lines.is_empty() { 0 } else { c.joins.len() };
    let scores = c.etas.len() + 1 + joins;
    assert!(scores <= MAX_SCORES);
    let mut pop: Vec<Live> = vec![Live { slot: NONE, node: NONE, stage: 0, r: Res::default(), hold: 2 }];
    let t0 = c.prefix.len();
    if t0 > 0 {
        let at = m.list.len() * k;
        p.acts()[at..at + t0].copy_from_slice(&c.prefix);
        let last = 2 * c.width as u32;
        let r = p.run(&[Job { parent: NONE, out: last, from: p.from as u32, n: t0 as u32, acts: at as u32, trace: at as u32, ..Job::NEW }])[0];
        if r.flags & OK == 0 || r.finish != u32::MAX {
            die::<()>("the run to start from is over before that tick");
        }
        // The stage is a history, not a place: walk the run through it.
        let way: Vec<Res> = p.trace()[at..at + t0].to_vec();
        let mut stage = 0;
        for w in way.windows(2) {
            stage = g.advance2(stage, w[1].cps, &w[0].p, &w[1].p);
        }
        pop = vec![Live { slot: last, node: NONE, stage, r, hold: 2 }];
    }
    let mut splits: Vec<(usize, f32)> = Vec::new();
    let mut fin: Vec<Finish> = Vec::new();
    // EVERY SITUATION ANY SURVIVOR WAS EVER IN, and when. The population moves
    // in step, so a car that comes to a closed cell is the same car, later: with
    // this the beam is a shortest-time search over cells and not a race between
    // copies of one idea at different delays.
    let mut closed: Map<usize> = Map::default();
    let (mut runs, mut checked, mut differ, mut lost) = (0usize, 0usize, 0usize, 0usize);
    let clock = std::time::Instant::now();
    let a_line = 50;
    let mut late = 0usize;
    let steps = ((c.limit * 100.0 - t0 as f32) / k as f32) as usize;
    for step in 0..steps {
        let now = t0 + step * k;
        let race = p.race_start() as i64 + 10 * (now + k) as i64;
        let from = (p.from + now) as u32;
        let branch = (c.width * c.branch / pop.len().max(1)).clamp(c.branch, 200).min(m.list.len());
        let mut jobs: Vec<Job> = Vec::with_capacity(pop.len() * branch);
        let mut who: Vec<(u32, u16)> = Vec::with_capacity(pop.len() * branch);
        for (i, l) in pop.iter().enumerate() {
            let mut tried = HashSet::with_capacity(branch);
            for b in 0..branch {
                let a = if b == 0 { l.hold } else { m.sample(&mut rng, &l.r) };
                if tried.insert(a) {
                    jobs.push(Job { parent: l.slot, out: NONE, from, n: k as u32, acts: (a * k) as u32, trace: NONE, ..Job::NEW });
                    who.push((i as u32, a as u16));
                }
            }
        }
        let res = p.run(&jobs);
        runs += jobs.len();
        // Score in parallel: place, and where the present motion leads.
        let n = res.len();
        let mut info: Vec<Option<(usize, Cell, [f32; MAX_SCORES])>> = vec![None; n];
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
                        let stage = g.advance2(par.stage, r.cps, if par.slot == NONE { &r.p } else { &par.r.p }, &r.p);
                        let cell = cell_of(stage, r, c.cell, 0, race);
                        let cross = (c.cell / (speed(r).max(1.0) * k as f32 * 0.01)).ceil().min(12.0) as usize;
                        if c.closed && closed.get(&cell).is_some_and(|&first| step > first + c.grace + cross) {
                            continue;
                        }
                        let mut s = [0.0; MAX_SCORES];
                        for (q, &(a, vm)) in c.etas.iter().enumerate() {
                            s[q] = g.eta(stage, &r.p, &r.v, a, vm);
                        }
                        s[c.etas.len()] = g.distance(stage, &r.p) - 1.6 * speed(r);
                        for q in 0..joins {
                            s[c.etas.len() + 1 + q] = c.lines.iter().map(|l| l.to_go(r, race, c.joins[q])).fold(90.0, f32::min);
                        }
                        *o = Some((stage, cell, s));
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
        let mut order: Vec<Vec<u32>> = (0..scores).map(|_| Vec::new()).collect();
        std::thread::scope(|s| {
            for (q, o) in order.iter_mut().enumerate() {
                let info = &info;
                s.spawn(move || {
                    let mut v: Vec<(f32, u32)> = info.iter().enumerate().filter_map(|(i, x)| x.map(|x| (x.2[q], i as u32))).collect();
                    v.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                    let v: Vec<u32> = v.into_iter().map(|x| x.1).collect();
                    *o = v;
                });
            }
        });
        let alive = order[0].len();
        if alive == 0 {
            println!("  the population died at {:.2} s", now as f32 / 100.0);
            break;
        }
        if joins > 0 {
            let q = scores - 1;
            let soonest = (now + k) as f32 * 0.01 + info[order[q][0] as usize].unwrap().2[q];
            // The guide knows pushes, not walls: just before a hit that the run
            // used, nobody seems able to make it. Give them time to be past it.
            late = if soonest > c.limit + 0.3 { late + k } else { 0 };
            if late >= 60 {
                if !c.quiet {
                    println!("  given up at {:.2} s: nobody would finish before {soonest:.2} s", (now + k) as f32 / 100.0);
                }
                break;
            }
        }
        let mut seen: HashSet<u64> = HashSet::new();
        let mut pick: Vec<u32> = Vec::with_capacity(c.width);
        let mut out = vec![false; n]; // picked, or a copy of something picked
        let mut ncells = 0;
        for fine in 0..5 {
            let cell = |i: usize| cell_of(info[i].unwrap().0, &res[i], c.cell, fine, race);
            let mut taken: Map<usize> = Map::with_capacity_and_hasher(2 * c.width, Default::default());
            for &i in &pick {
                *taken.entry(cell(i as usize)).or_default() += 1;
            }
            let mut used = out.clone();
            let mut at = [0usize; MAX_SCORES];
            loop {
                let before = pick.len();
                for q in 0..scores {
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
        for &i in &pick {
            let s = info[i as usize].unwrap().0;
            if s > 0 && splits.iter().all(|x| x.0 < s) {
                splits.push((s, (now + k) as f32 * 0.01));
                if !c.quiet { println!("  {} passed by {:.2} s, {:.0} km/h", g.targets[s - 1].name, (now + k) as f32 * 0.01, speed(&res[i as usize]) * 3.6); }
            }
        }
        if (now + k) % a_line < k && !c.quiet {
            let lead: Vec<String> = (0..scores)
                .map(|q| {
                    let i = order[q][0] as usize;
                    let r = &res[i];
                    format!("[{}] {:.2} ({:.0} {:.0} {:.0}) {:.0} km/h r{}{}", info[i].unwrap().0, info[i].unwrap().2[q], r.p[0], r.p[1], r.p[2], speed(r) * 3.6, (r.flags >> 8) & 3, (r.flags >> 10) & 3)
                })
                .collect();
            println!("  {:5.2} s {:7} tried {:6} open {:6} in {:5} cells kept  {}  [{:.0} s]", (now + k) as f32 / 100.0, jobs.len(), alive, pick.len(), ncells, lead.join(" | "), clock.elapsed().as_secs_f32());
        }
        pop = next;
    }
    fin.sort_by_key(|f| f.tick);
    if c.quiet {
        return fin;
    }
    println!(
        "  {} finishes, best {}; {:.1} M branches in {:.0} s = {:.0}/s; {} survivors simulated twice, {} differ; {} lost, {} workers died",
        fin.len(), fin.first().map(|f| format!("tick {}", f.tick)).unwrap_or("none".into()), runs as f64 / 1e6, clock.elapsed().as_secs_f32(),
        runs as f64 / clock.elapsed().as_secs_f64(), checked, differ, lost, p.deaths()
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
        closed: a.get("--closed") != Some("0"),
        etas: a.get("--etas").unwrap_or("40:150,75:170,130:200").split(',').map(|x| {
            let (a, v) = x.split_once(':').unwrap_or_else(|| die("--etas push:top,..."));
            (a.parse().unwrap_or_else(|_| die("--etas")), v.parse().unwrap_or_else(|_| die("--etas")))
        }).collect(),
        prefix: Vec::new(),
        quiet: a.get("--quiet").is_some(),
        lines: Vec::new(),
        joins: Vec::new(),
    };
    let mut p = crate::pool(a, 2 * c.width + 1);
    let mut lines = Vec::new();
    for t in a.all("--line") {
        let tape = crate::phys::load(t, p.from);
        let r = crate::polish::measure(&mut p, &g, tape).unwrap_or_else(|| die(format!("{t} does not finish")));
        lines.push(std::sync::Arc::new(crate::polish::line(&mut p, &g, &r)));
    }
    let joins = a.get("--joins").unwrap_or("60,130").split(',').map(|x| x.parse().unwrap_or_else(|_| die("--joins a,b"))).collect();
    let c = Cfg { prefix: a.get("--tape").map(|t| { let mut v = crate::phys::load(t, p.from); v.truncate(a.num("--at", 0)); v }).unwrap_or_default(), lines, joins, ..c };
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

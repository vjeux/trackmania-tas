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
use crate::value::{Net, Row};
use crate::{die, Args, Rng};
use forkoracle::inject::BodyState;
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
        // The pedal that pushes the way the car is going is most of every fast
        // drive, more so with the wheels down: gas, or in the air the brake when
        // it flies tail first, where the push is much stronger (`tmbeam lab`).
        let most = if r.flags & 15 != 0 { 0.74 } else { 0.55 };
        let f = axis(&r.q, 2);
        let back = r.flags & 15 == 0 && f[0] * r.v[0] + f[1] * r.v[1] + f[2] * r.v[2] < 0.0;
        let main = if back { 3 } else { 0 };
        let pedal = if rng.unit() < most { main } else { (main + 1 + rng.below(3)) % 4 };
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
    let slip = if along > 0.96 { 3 } else if along > 0.75 { 2 } else if along > 0.0 { 1 } else if along > -0.75 { 0 } else if along > -0.96 { 4 } else { 5 };
    let tilt = if u[1] > 0.9 { 3 } else if u[1] > 0.5 { 2 } else { (u[1] > -0.5) as u16 };
    let mut h = 0x9E37_79B9_7F4A_7C15u64;
    for x in [stage as u64, f(r.p[0], size) as u16 as u64, f(r.p[1], size * 0.5) as u16 as u64, f(r.p[2], size) as u16 as u64, hv as u64, (sp * z / 6.0) as u64, closing as u64 * 32 + (slip * 4 + tilt) as u64, ((r.flags >> 8) & 15) as u64 * 2 + (r.flags & 15 == 0) as u64, burst * 2 + (r.flags >> 7 & 1) as u64, mute * 4 + life] {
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
    /// Which of `Cfg::put` it started from, and the pose to put it in before its
    /// next tick.
    start: u32,
    pose: u32,
    slot: u32,
    node: u32,
    stage: usize,
    r: Res,
    hold: usize,
}

pub struct Finish {
    pub tick: usize,
    /// Ticks to the finish, or with `Cfg::until` a guess at them.
    pub worth: f32,
    pub start: usize,
    pub r: Res,
    pub tape: Vec<u32>,
}

/// A car that is through, as its place in the tree until its tape is wanted.
struct Through {
    tick: usize,
    worth: f32,
    start: u32,
    node: u32,
    last: u16,
    cell: Cell,
    r: Res,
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
    /// Put the car in each of these first: what could it do from there? The tapes
    /// that come out are not runs, they say which of these is worth getting to.
    pub put: Vec<BodyState>,
    /// Other runs to start from; each joins when the race is as old as it is.
    pub more: Vec<Vec<u32>>,
    /// Stop once past this many targets (0 = the finish): one section of the
    /// race, with the whole width on it.
    pub until: usize,
    /// How many ticks after the first car is through to go on.
    pub tail: usize,
    /// The time to the finish as learned from earlier searches (`tmbeam learn`),
    /// and how many places it fills for each one that another score fills.
    pub value: Option<std::sync::Arc<Net>>,
    pub share: usize,
    /// Write every state kept, with how soon its best drive finished.
    pub record: Option<PathBuf>,
}

/// Drive a tape from the start line into a slot: the state, and which targets
/// are behind it. The stage is a history, not a place, so the run is walked.
fn enter(p: &mut Pool, g: &Goal, tape: &[u32], slot: u32, at: usize) -> Option<(usize, Res)> {
    p.acts()[at..at + tape.len()].copy_from_slice(tape);
    let r = p.run(&[Job { out: slot, from: p.from as u32, n: tape.len() as u32, acts: at as u32, trace: at as u32, ..Job::NEW }])[0];
    if r.flags & OK == 0 || r.finish != u32::MAX {
        return None;
    }
    let mut stage = 0;
    for w in p.trace()[at..at + tape.len()].windows(2) {
        stage = g.advance2(stage, w[1].cps, &w[0].p, &w[1].p);
    }
    Some((stage, r))
}

const MAX_SCORES: usize = 7;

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
    let head = |start: u32| if c.put.is_empty() && start > 0 { &c.more[start as usize - 1] } else { &c.prefix };
    let tape_of = |tree: &Vec<(u32, u16)>, start: u32, mut n: u32, last: usize| -> Vec<u32> {
        let mut ms = vec![last];
        while n != NONE {
            ms.push(tree[n as usize].1 as usize);
            n = tree[n as usize].0;
        }
        head(start).iter().copied().chain(ms.iter().rev().flat_map(|&i| m.list[i].clone())).collect()
    };
    let joins = if c.lines.is_empty() { 0 } else { c.joins.len() };
    let past = (c.until > 0) as usize;
    let known = c.etas.len() + 1 + joins + past;
    let scores = known + c.value.is_some() as usize;
    assert!(scores <= MAX_SCORES);
    // Whose turn it is to fill a place.
    let turns: Vec<usize> = (0..known).chain(std::iter::repeat_n(known, if c.value.is_some() { c.share } else { 0 })).collect();
    let mut rows: Vec<Row> = Vec::new();
    let mut last = c.prefix.len();
    let mut pop: Vec<Live> = vec![Live { start: 0, pose: NONE, slot: NONE, node: NONE, stage: 0, r: Res::default(), hold: 2 }];
    let t0 = c.prefix.len();
    if t0 > 0 {
        let (stage, r) = enter(p, g, &c.prefix, 2 * c.width as u32, m.list.len() * k).unwrap_or_else(|| die("the run to start from is over before that tick"));
        pop = vec![Live { start: 0, pose: NONE, slot: 2 * c.width as u32, node: NONE, stage, r, hold: 2 }];
    }
    if !c.put.is_empty() {
        let l = pop.pop().unwrap();
        for (i, s) in c.put.iter().enumerate() {
            p.set_pose(i, s);
            let r = Res { q: s.quat_wxyz, p: s.pos, v: s.vel, w: s.ang_vel, ..l.r };
            pop.push(Live { start: i as u32, pose: i as u32, slot: l.slot, node: NONE, stage: l.stage, r, hold: 2 });
        }
    }
    let mut splits: Vec<(usize, f32)> = Vec::new();
    let mut through: Vec<Through> = Vec::new();
    let aim = Goal { targets: g.targets[..if c.until > 0 { c.until } else { g.targets.len() }].to_vec(), ..g.clone() };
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
        for (j, t) in c.more.iter().enumerate().filter(|(_, t)| t.len() == now) {
            let slot = (2 * c.width + 1 + j) as u32;
            if let Some((stage, r)) = enter(p, g, t, slot, m.list.len() * k) {
                pop.push(Live { start: j as u32 + 1, pose: NONE, slot, node: NONE, stage, r, hold: 2 });
            }
        }
        let branch = (c.width * c.branch / pop.len().max(1)).clamp(c.branch, 200).min(m.list.len());
        let mut jobs: Vec<Job> = Vec::with_capacity(pop.len() * branch);
        let mut who: Vec<(u32, u16)> = Vec::with_capacity(pop.len() * branch);
        for (i, l) in pop.iter().enumerate() {
            let mut tried = HashSet::with_capacity(branch);
            for b in 0..branch {
                let a = if b == 0 { l.hold } else { m.sample(&mut rng, &l.r) };
                if tried.insert(a) {
                    jobs.push(Job { parent: l.slot, pose: l.pose, out: NONE, from, n: k as u32, acts: (a * k) as u32, trace: NONE, ..Job::NEW });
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
                let (res, who, pop, closed, aim) = (&res, &who, &pop, &closed, &aim);
                s.spawn(move || {
                    let (mut ask, mut on): (Vec<Row>, Vec<usize>) = (Vec::new(), Vec::new());
                    for (j, o) in out.iter_mut().enumerate() {
                        let i = t * ch + j;
                        let r = &res[i];
                        if r.flags & OK == 0 || r.flags & (FELL | ENDED) != 0 || r.finish != u32::MAX || !r.p.iter().all(|x| x.is_finite()) || (c.only != 0 && (r.flags >> 8) & 3 != 0 && (r.flags >> 10) & 3 != c.only) {
                            continue;
                        }
                        let par = &pop[who[i].0 as usize];
                        let stage = g.advance2(par.stage, r.cps, if par.slot == NONE { &r.p } else { &par.r.p }, &r.p);
                        let cell = cell_of(stage, r, c.cell, 0, race);
                        let mut value = || {
                            if c.value.is_some() {
                                ask.push(Row::of(stage, r, race, now + k));
                                on.push(j);
                            }
                        };
                        if c.until > 0 && stage >= c.until {
                            value();
                            let go = c.lines.iter().map(|l| l.to_go(r, race, c.joins[0])).fold(90.0, f32::min);
                            let on = c.etas.iter().map(|&(a, vm)| g.eta(stage, &r.p, &r.v, a, vm)).sum::<f32>() / c.etas.len() as f32;
                            *o = Some((stage, cell, [if c.lines.is_empty() { on } else { go }; MAX_SCORES]));
                            continue;
                        }
                        let cross = (c.cell / (speed(r).max(1.0) * k as f32 * 0.01)).ceil().min(12.0) as usize;
                        if c.closed && closed.get(&cell).is_some_and(|&first| step > first + c.grace + cross) {
                            continue;
                        }
                        value();
                        let mut s = [0.0; MAX_SCORES];
                        for (q, &(a, vm)) in c.etas.iter().enumerate() {
                            s[q] = aim.eta(stage, &r.p, &r.v, a, vm);
                        }
                        s[c.etas.len()] = aim.distance(stage, &r.p) - 1.6 * speed(r);
                        for q in 0..joins {
                            s[c.etas.len() + 1 + q] = c.lines.iter().map(|l| l.to_go(r, race, c.joins[q])).fold(90.0, f32::min);
                        }
                        if past > 0 {
                            let (a, vm) = c.etas[c.etas.len() / 2];
                            s[known - 1] = g.eta(stage, &r.p, &r.v, a, vm);
                        }
                        *o = Some((stage, cell, s));
                    }
                    if let Some(net) = &c.value {
                        for (&j, v) in on.iter().zip(net.go(&ask)) {
                            let o = out[j].as_mut().unwrap();
                            o.2[known] = v;
                            if c.until > 0 && o.0 >= c.until {
                                o.2 = [v; MAX_SCORES];
                            }
                        }
                    }
                });
            }
        });
        for (i, r) in res.iter().enumerate() {
            if r.flags & OK == 0 {
                lost += 1;
            } else if r.finish != u32::MAX {
                let l = &pop[who[i].0 as usize];
                let tick = now + r.finish as usize;
                through.push(Through { tick, worth: tick as f32, start: l.start, node: l.node, last: who[i].1, cell: 0, r: *r });
            } else if let Some((stage, cell, s)) = info[i] {
                if c.until > 0 && stage >= c.until {
                    let l = &pop[who[i].0 as usize];
                    through.push(Through { tick: now + k, worth: (now + k) as f32 + 100.0 * s[0], start: l.start, node: l.node, last: who[i].1, cell, r: *r });
                    info[i] = None;
                }
            }
        }
        last = now + k;
        // Every later step is a later finish.
        if through.iter().map(|t| t.tick).min().is_some_and(|first| now + k >= first + c.tail) {
            break;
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
        // Not for one section: the limit is then the section's, not the race's.
        if joins > 0 && c.until == 0 {
            let q = known - 1;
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
                for &q in &turns {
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
            if c.record.is_some() {
                rows.push(Row::of(info[i].unwrap().0, &res[i], race, now + k));
            }
            next.push(Live { start: pop[pi as usize].start, pose: NONE, slot: bank + s as u32, node: tree.len() as u32 - 1, stage: info[i].unwrap().0, r: res[i], hold: m.hold[a as usize] });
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
                    format!("[{}] {:.2} ({:.0} {:.0} {:.0}) {:.0} km/h r{}{}{}", info[i].unwrap().0, info[i].unwrap().2[q], r.p[0], r.p[1], r.p[2], speed(r) * 3.6, (r.flags >> 8) & 3, (r.flags >> 10) & 3, if c.put.is_empty() { String::new() } else { format!(" put {}", pop[who[i].0 as usize].start) })
                })
                .collect();
            println!("  {:5.2} s {:7} tried {:6} open {:6} in {:5} cells kept  {}  [{:.0} s]", (now + k) as f32 / 100.0, jobs.len(), alive, pick.len(), ncells, lead.join(" | "), clock.elapsed().as_secs_f32());
        }
        pop = next;
    }
    if let Some(f) = &c.record {
        crate::value::settle(&mut rows, |i| tree[i].0, through.iter().filter(|t| c.until == 0 || t.worth == t.tick as f32).map(|t| (t.node, t.tick)), last);
        crate::value::write(f, &rows);
    }
    let found = through.len();
    through.sort_by(|a, b| a.worth.total_cmp(&b.worth));
    let mut seen = HashSet::new();
    let fin: Vec<Finish> = through
        .iter()
        .filter(|t| c.until == 0 || seen.insert(t.cell))
        .take(4000)
        .map(|t| Finish { tick: t.tick, worth: t.worth, start: t.start as usize, r: t.r, tape: tape_of(&tree, t.start, t.node, t.last as usize) })
        .collect();
    if c.quiet {
        return fin;
    }
    println!(
        "  {} finishes, best {}; {:.1} M branches in {:.0} s = {:.0}/s; {} survivors simulated twice, {} differ; {} lost, {} workers died",
        found, fin.first().map(|f| if c.until > 0 { format!("tick {}, worth {:.0}", f.tick, f.worth) } else { format!("tick {}", f.tick) }).unwrap_or("none".into()), runs as f64 / 1e6, clock.elapsed().as_secs_f32(),
        runs as f64 / clock.elapsed().as_secs_f64(), checked, differ, lost, p.deaths()
    );
    fin
}

/// Write tapes as ghosts.
pub fn write(a: &Args, tapes: &[Vec<u32>], from: usize, out: &Path, tag: &str) -> Vec<PathBuf> {
    let p = tmsearch::tape::Patcher::build(a.need("--template")).unwrap_or_else(die);
    std::fs::create_dir_all(out).unwrap_or_else(die);
    tapes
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
        .collect()
}

/// Write tapes as ghosts and ask the PLAIN server. (time ms, file) best first.
pub fn certify(a: &Args, tapes: &[Vec<u32>], from: usize, out: &Path, tag: &str) -> Vec<(i64, PathBuf)> {
    let paths = write(a, tapes, from, out, tag);
    let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
    let server = a.get("--server").map(String::from).or(std::env::var("TM_SERVER").ok()).unwrap_or_else(|| die("TM_SERVER"));
    let r = ghost::oracle::validate_many(Path::new(&server), &refs, ghost::oracle::MapsMode::One(Path::new(a.need("--map"))), tag).unwrap_or_else(die);
    let mut v: Vec<(i64, PathBuf)> = r.iter().filter_map(|x| x.time_ms.map(|t| (t, out.join(&x.file)))).collect();
    v.sort();
    println!("plain server: {} of {} files finish{}", v.len(), paths.len(), v.first().map(|b| format!(", best {}.{:03}  {}", b.0 / 1000, b.0 % 1000, b.1.display())).unwrap_or_default());
    v
}

/// Every `--tape`, and every ghost in each directory `--tapes`.
fn tape_files(a: &Args) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = a.all("--tape").iter().map(PathBuf::from).collect();
    for d in a.all("--tapes") {
        let mut v: Vec<PathBuf> = std::fs::read_dir(d).unwrap_or_else(die).map(|e| e.unwrap().path()).filter(|q| q.to_string_lossy().ends_with(".Ghost.Gbx")).collect();
        v.sort();
        files.extend(v);
    }
    files
}

/// `tmbeam rank --tapes DIR --cut NAME --goal F`: when each run passes a target
/// and how fast it is then. The soonest, then the fastest.
pub fn rank(a: &Args) {
    let g = Goal::load(a.need("--goal")).unwrap_or_else(die);
    let cut = target(&g, a.need("--cut"));
    let mut p = crate::pool(a, 4);
    p.set_floor(g.floor);
    p.set_total(g.total);
    let mut rows = Vec::new();
    let files = tape_files(a);
    for f in &files {
        let t = crate::phys::load(&f.to_string_lossy(), p.from);
        p.acts()[..t.len()].copy_from_slice(&t);
        let r = p.run(&[Job { from: p.from as u32, n: t.len() as u32, trace: 0, ..Job::NEW }])[0];
        let mut stage = 0;
        let tr = &p.trace()[..r.ticks as usize];
        if let Some(i) = tr.windows(2).position(|w| { stage = g.advance2(stage, w[1].cps, &w[0].p, &w[1].p); stage > cut }) {
            rows.push((i + 2, speed(&tr[i + 1]) * 3.6, tr[i + 1].p, f));
        }
    }
    println!("{} of {} runs pass {}", rows.len(), files.len(), g.targets[cut].name);
    let n = a.num("--show", 10usize);
    let say = |r: &(usize, f32, [f32; 3], &PathBuf)| println!("  {:5.2} s  {:4.0} km/h  ({:.0} {:.0} {:.0})  {}", r.0 as f32 / 100.0, r.1, r.2[0], r.2[1], r.2[2], r.3.display());
    rows.sort_by(|x, y| x.0.cmp(&y.0).then(y.1.total_cmp(&x.1)));
    println!("soonest:");
    rows.iter().take(n).for_each(say);
    rows.sort_by(|x, y| y.1.total_cmp(&x.1));
    println!("fastest:");
    rows.iter().take(n).for_each(say);
}

fn target(g: &Goal, name: &str) -> usize {
    g.targets.iter().position(|t| t.name == name).unwrap_or_else(|| die(format!("no {name} in the goal")))
}

/// The runs to start from: each cut at tick `--at`, or where it passes the
/// target `--cut`, and all a whole number of steps apart.
fn heads(a: &Args, p: &mut Pool, g: &Goal, files: &[PathBuf], k: usize) -> Vec<Vec<u32>> {
    let cut = a.get("--cut").map(|n| target(g, n));
    p.set_floor(g.floor);
    p.set_total(g.total);
    let mut v = Vec::new();
    for f in files {
        let mut t = crate::phys::load(&f.to_string_lossy(), p.from);
        let mut n = a.num("--at", 0usize);
        if let Some(cut) = cut {
            p.acts()[..t.len()].copy_from_slice(&t);
            let r = p.run(&[Job { from: p.from as u32, n: t.len() as u32, trace: 0, ..Job::NEW }])[0];
            let mut stage = 0;
            let Some(i) = p.trace()[..r.ticks as usize].windows(2).position(|w| { stage = g.advance2(stage, w[1].cps, &w[0].p, &w[1].p); stage > cut }) else {
                println!("{} never gets there", f.display());
                continue;
            };
            n = i + 2;
        }
        t.truncate(n);
        v.push(t);
    }
    let base = v.iter().map(|t| t.len()).min().unwrap_or(0);
    for t in &mut v {
        t.truncate(base + (t.len() - base) / k * k);
    }
    v.sort_by_key(|t| t.len());
    v.dedup();
    if v.len() > 1 {
        println!("{} runs to start from, {:.2} to {:.2} s old", v.len(), base as f32 / 100.0, v.last().unwrap().len() as f32 / 100.0);
    }
    v
}

/// `--put x,y,z,yaw,pitch,roll,speed,slip,vy` (repeatable): the car there, nose
/// along `yaw`, moving along `yaw + slip`. Each is a number or `from:to:count`.
fn puts(a: &Args) -> Vec<BodyState> {
    let mut out = Vec::new();
    for s in a.all("--put") {
        let ax: Vec<Vec<f32>> = s
            .split(',')
            .map(|f| {
                let v: Vec<f32> = f.split(':').map(|x| x.parse().unwrap_or_else(|_| die("--put number"))).collect();
                match v[..] {
                    [x] => vec![x],
                    [x, y, n] if n >= 2.0 => (0..n as usize).map(|i| x + (y - x) * i as f32 / (n - 1.0)).collect(),
                    _ => die("--put: a number or from:to:count"),
                }
            })
            .collect();
        if ax.len() != 9 {
            die::<()>("--put x,y,z,yaw,pitch,roll,speed,slip,vy");
        }
        for t in 0..ax.iter().map(|v| v.len()).product() {
            let mut r: usize = t;
            let v: Vec<f32> = ax.iter().map(|x| { let y = x[r % x.len()]; r /= x.len(); y }).collect();
            let dir = (v[3] + v[7]).to_radians();
            out.push(BodyState { pos: [v[0], v[1], v[2]], quat_wxyz: crate::lab::quat(v[3], v[4], v[5]), vel: [dir.sin() * v[6], v[8], dir.cos() * v[6]], ang_vel: [0.0; 3] });
        }
    }
    out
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
        put: puts(a),
        more: Vec::new(),
        until: a.get("--until").map(|n| 1 + target(&g, n)).unwrap_or(0),
        tail: a.num("--tail", 0),
        value: a.get("--value").map(|f| std::sync::Arc::new(Net::load(f))),
        share: a.num("--share", 4),
        record: a.get("--record").map(PathBuf::from),
    };
    let files = tape_files(a);
    let mut p = crate::pool(a, 2 * c.width + 1 + files.len());
    let mut lines = Vec::new();
    for t in a.all("--line") {
        let tape = crate::phys::load(t, p.from);
        let r = crate::polish::measure(&mut p, &g, tape).unwrap_or_else(|| die(format!("{t} does not finish")));
        lines.push(std::sync::Arc::new(crate::polish::line(&mut p, &g, &r)));
    }
    let joins = a.get("--joins").unwrap_or("60,130").split(',').map(|x| x.parse().unwrap_or_else(|_| die("--joins a,b"))).collect();
    let mut heads = heads(a, &mut p, &g, &files, c.ticks);
    let prefix = if heads.is_empty() { Vec::new() } else { heads.remove(0) };
    let c = Cfg { prefix, more: heads, lines, joins, ..c };
    let f = beam(&mut p, &g, &c);
    if !c.put.is_empty() {
        let mut seen = HashSet::new();
        for x in f.iter().filter(|x| seen.insert(x.start)).take(16) {
            let s = &c.put[x.start];
            let d = crate::drive::deg(&s.quat_wxyz);
            println!("  tick {} at {:.0} km/h from put {}: {:?}, yaw {:.0} pitch {:.0} roll {:.0}, {:?} m/s", x.tick, speed(&x.r) * 3.6, x.start, s.pos, d[0], d[1], d[2], s.vel);
        }
        return;
    }
    let from = p.from;
    drop(p);
    if c.until > 0 {
        for x in f.iter().take(12) {
            let d = crate::drive::deg(&x.r.q);
            println!("  tick {} worth {:.1} from run {}: ({:.0} {:.0} {:.0}) {:.0} km/h, v {:.0} {:.0} {:.0}, yaw {:.0} pitch {:.0} roll {:.0}", x.tick, x.worth, x.start, x.r.p[0], x.r.p[1], x.r.p[2], speed(&x.r) * 3.6, x.r.v[0], x.r.v[1], x.r.v[2], d[0], d[1], d[2]);
        }
        let tapes: Vec<Vec<u32>> = f.into_iter().map(|f| f.tape).take(a.num("--keep", 200)).collect();
        println!("{} files in {}", write(a, &tapes, from, Path::new(a.need("--out")), &format!("s{}", c.seed)).len(), a.need("--out"));
        return;
    }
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

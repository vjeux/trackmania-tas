//! The beam. Every state in the population is at the SAME race time, so "better"
//! is only ever about where the car is and how it is moving.
//!
//! Selection is by CELL first and score second. A beam that keeps the N best by
//! distance keeps N copies of one idea and loses the route that starts slower;
//! a cell is (gates, place, direction, speed, attitude, reactor), and no cell
//! may hold more than `--cap` survivors. Three scores share the population, so
//! no single opinion of "ahead" decides which routes live.

use crate::engine::{Act, Door, Engine, Live, Out, State};
use crate::goal::Goal;
use crate::{die, Args, Rng};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;

type Cell = (u8, i16, i16, i16, u8, u8, u8, u8);

struct Cand {
    live: Live,
    stage: usize,
    cell: Cell,
    score: [f32; 3],
    d: f32,
}

fn cell_of(stage: usize, s: &State, size: f32) -> Cell {
    let f = |x: f32, w: f32| (x / w).floor().clamp(-30000.0, 30000.0) as i16;
    let sp = s.speed();
    let hv = if sp < 4.0 {
        0
    } else {
        let h = ((s.v[2].atan2(s.v[0]) / std::f32::consts::TAU + 0.5) * 12.0) as u8;
        1 + h + 13 * if s.v[1] > 6.0 { 2 } else { (s.v[1] < -6.0) as u8 }
    };
    let (u, fw) = (s.axis(1), s.axis(2));
    let third = |x: f32| if x > 0.5 { 2u8 } else { (x > -0.5) as u8 };
    // Which way the nose points relative to the motion matters as much as the
    // attitude: a reactor pushes along the car's own axis.
    let nose = if sp < 4.0 { 0.0 } else { (0..3).map(|i| fw[i] * s.v[i]).sum::<f32>() / sp };
    (
        stage as u8, f(s.p[0], size), f(s.p[1], size * 0.5), f(s.p[2], size), hv, (sp / 8.0) as u8,
        third(u[1]) * 3 + third(nose), s.rlvl * 4 + s.rtype,
    )
}

fn sample_act(rng: &mut Rng, st: &State, last: Option<Act>, i: usize) -> Act {
    if let (0, Some(a)) = (i, last) {
        return a;
    }
    let steer = [-127i8, -127, -127, -60, 0, 0, 0, 60, 127, 127, 127][rng.below(11)];
    let r = rng.unit();
    let (gas, brake) = if st.wheels != 0 && st.rlvl == 0 {
        if r < 0.76 { (true, false) } else if r < 0.88 { (true, true) } else if r < 0.94 { (false, false) } else { (false, true) }
    } else {
        [(true, false), (true, true), (false, false), (false, true)][rng.below(4)]
    };
    Act { steer, gas, brake }
}

pub struct Finish {
    pub ms: i64,
    pub tape: Vec<Act>,
}

pub fn write_ghost(p: &tmsearch::tape::Patcher, from: usize, tape: &[Act], path: &Path) {
    let mut i = p.template.clone();
    for t in from..i.len() {
        let a = tape.get(t - from).copied().unwrap_or(Act { steer: 0, gas: false, brake: false });
        (i.steer[t], i.gas[t], i.brake[t]) = (a.steer, a.gas, a.brake);
    }
    std::fs::write(path, p.file(&i)).unwrap_or_else(die);
}

pub struct Cfg {
    pub width: usize,
    pub branch: usize,
    pub ticks: usize,
    pub cell: f32,
    pub cap: usize,
    pub seconds: f32,
    pub threads: usize,
    pub seed: u64,
    pub redepth: u32,
}

pub fn beam(e: &Engine, doors: &[Mutex<Door>], g: &Goal, c: &Cfg, on_finish: &(dyn Fn(&Finish) + Sync)) -> Vec<Finish> {
    let finishes: Mutex<Vec<Finish>> = Mutex::new(Vec::new());
    let best = AtomicU64::new(u64::MAX);
    let (moved, bad) = (AtomicU64::new(0), AtomicU64::new(0));
    let nr = e.roots.len();
    let mut pop: Vec<(Live, usize)> = Vec::new();
    {
        // The start itself, once per root: one tick, so the first macro starts
        // where a driver's first input does.
        let mut door = doors[0].lock().unwrap();
        for r in 0..nr {
            match e.replay(&mut door, r, &[Act { steer: 0, gas: true, brake: false }]) {
                Ok(Out::Live(l)) => pop.push((l, 0)),
                Ok(_) => die::<()>("the first tick ended the run"),
                Err(x) => eprintln!("{x}"),
            }
        }
    }
    let steps = (c.seconds * 100.0 / c.ticks as f32) as usize;
    let t0 = std::time::Instant::now();
    for step in 0..steps {
        let now = 1 + step * c.ticks;
        if best.load(Relaxed) != u64::MAX && now as u64 * 10 >= best.load(Relaxed) {
            break;
        }
        let parents = pop.len();
        // Fewer parents than the width: more children each, never fewer runs.
        let branch = (c.width * c.branch / parents.max(1)).clamp(c.branch, 60);
        let queues: Vec<Mutex<Vec<(Live, usize)>>> = (0..nr).map(|_| Mutex::new(Vec::new())).collect();
        let mut load = vec![0usize; nr];
        let quota = parents / nr + 1;
        let mut spill = Vec::new();
        for (l, s) in pop.drain(..) {
            if load[l.root] < quota + quota / 4 && l.depth < c.redepth {
                load[l.root] += 1;
                queues[l.root].lock().unwrap().push((l, s));
            } else {
                spill.push((l, s));
            }
        }
        // The rest move to the emptiest trees, re-simulated and compared bit
        // for bit there.
        let mut homes: Vec<Vec<(Live, usize)>> = (0..nr).map(|_| Vec::new()).collect();
        for x in spill {
            let r = (0..nr).min_by_key(|&r| load[r]).unwrap();
            load[r] += 1;
            homes[r].push(x);
        }
        let homes: Vec<Mutex<Vec<(Live, usize)>>> = homes.into_iter().map(Mutex::new).collect();
        let shards: Vec<Mutex<HashMap<Cell, Vec<Cand>>>> = (0..64).map(|_| Mutex::new(HashMap::new())).collect();
        let runs = AtomicU64::new(0);
        std::thread::scope(|sc| {
            for t in 0..c.threads {
                let (queues, homes, shards, runs, best, finishes, moved, bad) = (&queues, &homes, &shards, &runs, &best, &finishes, &moved, &bad);
                sc.spawn(move || {
                    let mut door = doors[t].lock().unwrap();
                    let mut rng = Rng::new(c.seed ^ ((step as u64) << 20) ^ ((t as u64) << 44) ^ 0x5151);
                    let done = |ms: i64, tape: Vec<Act>| {
                        if (ms as u64) < best.fetch_min(ms as u64, Relaxed) {
                            println!("    FINISH {}.{:03} (fork engine)", ms / 1000, ms % 1000);
                        }
                        let f = Finish { ms, tape };
                        on_finish(&f);
                        finishes.lock().unwrap().push(f);
                    };
                    for k in 0..nr {
                        let r = (t + k) % nr;
                        loop {
                            let job = queues[r].lock().unwrap().pop();
                            let (mut l, stage) = match job {
                                Some(j) => j,
                                None => match homes[r].lock().unwrap().pop() {
                                    None => break,
                                    Some((l, s)) => match e.migrate(&mut door, l, r) {
                                        Ok(l) => { moved.fetch_add(1, Relaxed); (l, s) }
                                        Err(x) => { eprintln!("{x}"); bad.fetch_add(1, Relaxed); continue }
                                    },
                                },
                            };
                            let last = l.tape.last().copied();
                            let mut tried: Vec<Act> = Vec::with_capacity(branch);
                            for i in 0..branch {
                                let a = sample_act(&mut rng, &l.st, last, i);
                                if tried.contains(&a) {
                                    continue;
                                }
                                tried.push(a);
                                runs.fetch_add(1, Relaxed);
                                let mut n = match e.extend(&mut door, &mut l, &vec![a; c.ticks]) {
                                    Ok(Out::Live(n)) => n,
                                    Ok(Out::Ended(Some(ms), _)) => {
                                        let mut tape = l.tape.clone();
                                        tape.extend(vec![a; c.ticks]);
                                        done(ms, tape);
                                        continue;
                                    }
                                    Ok(Out::Ended(None, _)) => continue,
                                    Err(x) => { eprintln!("{x}"); bad.fetch_add(1, Relaxed); continue }
                                };
                                if n.st.cps >= g.total {
                                    let from = e.from() + n.tape.len();
                                    if let Ok(j) = n.node.run(from, &[]) {
                                        if let Some(ms) = forkoracle::forksrv::parse_result(&j).0 {
                                            done(ms, n.tape.clone());
                                        }
                                    }
                                    continue;
                                }
                                if n.st.p[1] < g.floor || !n.st.p[0].is_finite() {
                                    continue;
                                }
                                let stage = g.advance(stage, &n.st);
                                let (d, toward) = g.measure(stage, &n.st);
                                let cell = cell_of(stage, &n.st, c.cell);
                                let score = [d - 0.4 * toward, d - 1.6 * toward, d - 1.6 * n.st.speed()];
                                let h = (cell.1 as usize).wrapping_mul(31) ^ (cell.3 as usize).wrapping_mul(17) ^ cell.4 as usize;
                                let mut m = shards[h % 64].lock().unwrap();
                                let v = m.entry(cell).or_default();
                                if v.iter().any(|x| x.live.st == n.st) {
                                    continue; // the input changed nothing
                                }
                                let x = Cand { live: n, stage, cell, score, d };
                                if v.len() < 2 * c.cap {
                                    v.push(x);
                                } else if let Some(w) = v.iter_mut().max_by(|a, b| a.score[1].total_cmp(&b.score[1])) {
                                    if x.score[1] < w.score[1] {
                                        *w = x;
                                    }
                                }
                            }
                        }
                    }
                });
            }
        });
        let mut all: Vec<Option<Cand>> = shards.into_iter().flat_map(|m| m.into_inner().unwrap().into_values().flatten()).map(Some).collect();
        if all.is_empty() {
            println!("  the population died at {:.2} s", now as f32 / 100.0);
            break;
        }
        let kept = all.len();
        let mut cells: HashMap<Cell, usize> = HashMap::new();
        for x in all.iter().flatten() {
            *cells.entry(x.cell).or_default() += 1;
        }
        let ncells = cells.len();
        let mut order: Vec<Vec<usize>> = (0..3)
            .map(|m| {
                let mut v: Vec<usize> = (0..all.len()).collect();
                v.sort_by(|&a, &b| all[a].as_ref().unwrap().score[m].total_cmp(&all[b].as_ref().unwrap().score[m]));
                v.reverse(); // pop from the back
                v
            })
            .collect();
        let lead = order.iter().filter_map(|v| v.last().map(|&i| {
            let x = all[i].as_ref().unwrap();
            format!("[{}] d {:.0} ({:.0} {:.0} {:.0}) {:.0} km/h r{}{}", x.stage, x.d, x.live.st.p[0], x.live.st.p[1], x.live.st.p[2], x.live.st.speed() * 3.6, x.live.st.rlvl, x.live.st.rtype)
        })).collect::<Vec<_>>().join(" | ");
        let mut taken: HashMap<Cell, usize> = HashMap::new();
        let mut live = 3;
        while pop.len() < c.width && live > 0 {
            live = 0;
            for v in order.iter_mut() {
                while let Some(i) = v.pop() {
                    let Some(x) = &all[i] else { continue };
                    let n = taken.entry(x.cell).or_default();
                    if *n >= c.cap {
                        continue;
                    }
                    *n += 1;
                    let x = all[i].take().unwrap();
                    pop.push((x.live, x.stage));
                    live += 1;
                    break;
                }
                if pop.len() >= c.width {
                    break;
                }
            }
        }
        if step % 5 == 4 || step + 1 == steps {
            println!(
                "  {:5.2} s  {:5} runs  {:5} kept in {:5} cells -> {:4}   {lead}   [{:.0} s, moved {} ok, {} bad]",
                (now + c.ticks) as f32 / 100.0, runs.load(Relaxed), kept, ncells, pop.len(), t0.elapsed().as_secs_f32(), moved.load(Relaxed), bad.load(Relaxed)
            );
        }
    }
    let mut f = finishes.into_inner().unwrap();
    f.sort_by_key(|x| x.ms);
    println!("  {} finishes in {:.0} s; {} states moved between processes and compared bit for bit, {} failures", f.len(), t0.elapsed().as_secs_f32(), moved.load(Relaxed), bad.load(Relaxed));
    f
}

pub fn run(a: &Args) {
    let g = Goal::load(a.need("--goal")).unwrap_or_else(die);
    let out = PathBuf::from(a.need("--out"));
    std::fs::create_dir_all(&out).unwrap_or_else(die);
    let (e, p) = crate::open(a);
    let c = Cfg {
        width: a.num("--width", 3000),
        branch: a.num("--branch", 6),
        ticks: a.num("--ticks", 10),
        cell: a.num("--cell", 12.0),
        cap: a.num("--cap", 2),
        seconds: a.num("--limit", 18.0),
        threads: a.num("--threads", 40),
        seed: a.num("--seed", 1),
        redepth: a.num("--redepth", 15),
    };
    let doors: Vec<Mutex<Door>> = (0..c.threads).map(|i| Mutex::new(e.door(i).unwrap_or_else(die))).collect();
    let mut f = beam(&e, &doors, &g, &c, &|_| {});
    f.dedup_by(|a, b| a.ms == b.ms);
    f.truncate(a.num("--keep", 12));
    let from = e.from();
    let paths: Vec<PathBuf> = f
        .iter()
        .map(|x| {
            let q = out.join(format!("s{}-{:05}.Ghost.Gbx", c.seed, x.ms));
            write_ghost(&p, from, &x.tape, &q);
            q
        })
        .collect();
    drop(doors);
    drop(e);
    if paths.is_empty() {
        println!("no finish");
        return;
    }
    // THE RESULT IS WHAT THE PLAIN SERVER SAYS about the written file.
    let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
    let server = a.get("--server").map(String::from).or(std::env::var("TM_SERVER").ok()).unwrap();
    let r = ghost::oracle::validate_many(Path::new(&server), &refs, ghost::oracle::MapsMode::One(Path::new(a.need("--map"))), "tmbeam").unwrap_or_else(die);
    for x in &r {
        println!("plain server: {}  {}", x.file, x.secs());
    }
}

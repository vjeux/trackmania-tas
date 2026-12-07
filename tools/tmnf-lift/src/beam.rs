//! Beam search over keyboard inputs after a human prefix. The tape grows in
//! blocks of B ticks; each block holds one key state (accelerate always on;
//! brake on/off; steer left/none/right). Every child is scored by a rollout
//! that holds accelerate only (neutral steering): how high the car climbs
//! from there, whether it gets over, whether it finishes. That value rewards
//! "climbable" states before any climb has happened.
use crate::bench::*;
use crate::fv::*;
use crate::script::{self, KeyTape};
use crate::{die, Args};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Default)]
struct Track {
    y_max: f32,
    contact_ms: i64,
    stuck: u32,
    over_ms: i64,
    finish_ms: i64,
    dead: bool,
    over_progress: f32,
    x_at_ymax: f32,
    x_high: f32,
}

impl Track {
    fn new() -> Track {
        Track { y_max: 0.0, contact_ms: -1, stuck: 0, over_ms: -1, finish_ms: -1, dead: false, over_progress: 0.0, x_at_ymax: 0.0, x_high: 0.0 }
    }
    fn update(&mut self, t: i64, s: &State) {
        let fl = crate::wheel_world(s, 0);
        if s.wheel_contact[0] != 0 && fl[2] < WALL_Z + WHEEL_R + 0.05 && fl[2] > WALL_Z - 0.3 && fl[0] > 288.0 && fl[0] < FIN_X1 && fl[1] < WALL_TOP + 0.5 {
            if self.contact_ms < 0 {
                self.contact_ms = t;
            }
            if s.wheel_contact[1] == 0 && s.wheel_contact[2] == 0 && s.wheel_contact[3] == 0 {
                self.stuck += 1;
            }
        }
        if t >= 12000 && s.pos[2] > 480.5 && s.pos[2] < 515.0 && s.pos[0] > 285.0 && s.pos[0] < 452.0 && s.pos[1] > self.y_max {
            self.y_max = s.pos[1];
            self.x_at_ymax = s.pos[0];
        }
        if t >= 12000 && s.pos[1] >= 78.5 && s.pos[2] > 476.0 && s.pos[0] > self.x_high && s.pos[0] < 452.0 {
            self.x_high = s.pos[0];
        }
        if t >= 12000 && s.pos[1] >= 79.0 && s.pos[0] > 414.0 && s.pos[0] < 450.0 && 483.5 - s.pos[2] > self.over_progress {
            self.over_progress = 483.5 - s.pos[2];
        }
        if self.over_ms < 0 && s.pos[2] < 479.0 && s.pos[1] > 76.0 && s.pos[0] > FIN_X0 && s.pos[0] < FIN_X1 {
            self.over_ms = t;
        }
        if s.race_completed != 0 && self.finish_ms < 0 {
            self.finish_ms = s.finish_time_ms as i64;
        }
        if self.over_ms < 0 && ((s.pos[0] > FIN_X1 + 4.0 && s.pos[2] > 470.0) || s.pos[1] < 55.0) {
            self.dead = true;
        }
    }
}

fn value(c: &Track, r: &Track) -> f64 {
    let y = c.y_max.max(r.y_max).min(82.0) as f64;
    let mut v = y + 0.001 * c.stuck.max(r.stuck) as f64 + 2.0 * c.over_progress.max(r.over_progress).min(6.0) as f64 + 0.05 * (c.x_at_ymax.max(r.x_at_ymax) - 380.0).clamp(0.0, 40.0) as f64 + 0.3 * (c.x_high.max(r.x_high) - 385.0).clamp(0.0, 50.0) as f64;
    let over = if c.over_ms >= 0 { c.over_ms } else { r.over_ms };
    if over >= 0 {
        v += 20.0 + (20000 - over) as f64 / 1000.0;
    }
    let fin = if c.finish_ms >= 0 { c.finish_ms } else { r.finish_ms };
    if fin >= 0 {
        v += 50.0 + (24000 - fin) as f64 / 100.0;
    }
    v
}

#[derive(Clone)]
struct Node {
    snap: Arc<Snap>,
    tape: Vec<(bool, bool, i8)>,
    committed: Track,
    rollout: Track,
    value: f64,
    pos: [f32; 3],
}

const OPTIONS: [(bool, bool, i8); 6] = [(true, false, 0), (true, false, -1), (true, false, 1), (true, true, 0), (true, true, -1), (true, true, 1)];

pub fn cmd_beam(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let prefix = crate::approach::load_prefix(a, &base);
    let threads: usize = a.num("threads", 38);
    let width: usize = a.num("width", 200);
    let block: usize = a.num("block", 5);
    let per_parent: usize = a.num("per-parent", 3);
    let horizon_ms: i64 = a.num("rollout-ms", 3000);
    let end_ms: i64 = a.num("end-ms", 21000);
    let t0 = prefix.cut_user_ms;
    let mut workers: Vec<Worker> = (0..threads).map(|_| Worker::new(&mut base, &prefix).unwrap()).collect();
    // root: the prefix snapshot, reached by a worker
    let root_snap = workers[0].prefix_snap();
    let mut beam: Vec<Node> = vec![Node { snap: Arc::new(root_snap), tape: vec![], committed: Track::new(), rollout: Track::new(), value: 0.0, pos: [0.0; 3] }];
    let mut log = std::io::BufWriter::new(std::fs::File::create(a.req("out")).unwrap());
    let start = std::time::Instant::now();
    let mut step = 0usize;
    loop {
        let tape_ms = t0 + (beam[0].tape.len() as i64) * script::TICK_MS;
        if tape_ms >= end_ms || beam.iter().any(|n| n.committed.finish_ms >= 0) {
            break;
        }
        let jobs: Vec<(usize, usize)> = (0..beam.len()).flat_map(|p| (0..OPTIONS.len()).map(move |o| (p, o))).collect();
        let results: Mutex<Vec<Option<Node>>> = Mutex::new(vec![None; jobs.len()]);
        let next = AtomicUsize::new(0);
        std::thread::scope(|sc| {
            for w in workers.iter_mut() {
                let jobs = &jobs;
                let beam = &beam;
                let results = &results;
                let next = &next;
                let prefix = &prefix;
                sc.spawn(move || loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= jobs.len() {
                        break;
                    }
                    let (p, o) = jobs[i];
                    let parent = &beam[p];
                    let mut tape = parent.tape.clone();
                    for _ in 0..block {
                        tape.push(OPTIONS[o]);
                    }
                    let committed_len = tape.len();
                    let roll_ticks = (horizon_ms / script::TICK_MS) as usize;
                    let mut full = tape.clone();
                    for _ in 0..roll_ticks {
                        full.push((true, false, 0));
                    }
                    let ev = prefix.with_tape(&KeyTape { start_ms: t0, ticks: full });
                    if w.sim.restore(&parent.snap).is_err() || w.sim.set_inputs(&ev).is_err() {
                        continue;
                    }
                    let mut c = parent.committed;
                    let mut s = State::default();
                    let mut t = 0i64;
                    for _ in 0..block {
                        s = match w.sim.step(1) {
                            Ok(s) => s,
                            Err(_) => break,
                        };
                        t = s.time_ms as i64 - prefix.origin - script::TICK_MS;
                        c.update(t, &s);
                        if s.race_completed != 0 {
                            break;
                        }
                    }
                    let snap = w.sim.capture();
                    let pos = s.pos;
                    let mut r = Track::new();
                    r.y_max = c.y_max;
                    if c.finish_ms < 0 && !c.dead {
                        for _ in 0..roll_ticks {
                            let s2 = match w.sim.step(1) {
                                Ok(s) => s,
                                Err(_) => break,
                            };
                            let t2 = s2.time_ms as i64 - prefix.origin - script::TICK_MS;
                            r.update(t2, &s2);
                            if s2.race_completed != 0 || r.dead || t2 >= end_ms + 2500 {
                                break;
                            }
                            if r.over_ms >= 0 && t2 > r.over_ms + 2500 && r.finish_ms < 0 {
                                // over but not finished within the window: keep going a bit only
                            }
                        }
                    }
                    let _ = (committed_len, t);
                    let v = if c.dead { -1.0 } else { value(&c, &r) };
                    results.lock().unwrap()[i] = Some(Node { snap: Arc::new(snap), tape, committed: c, rollout: r, value: v, pos });
                });
            }
        });
        let mut children: Vec<(usize, Node)> = results.into_inner().unwrap().into_iter().zip(jobs.iter()).filter_map(|(n, &(p, _))| n.map(|n| (p, n))).collect();
        children.sort_by(|x, y| y.1.value.partial_cmp(&x.1.value).unwrap());
        let mut per: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        let mut seen: std::collections::HashSet<(i64, i64, i64)> = std::collections::HashSet::new();
        let mut next_beam: Vec<Node> = Vec::with_capacity(width);
        for (p, n) in children {
            if next_beam.len() >= width {
                break;
            }
            let k = per.entry(p).or_insert(0);
            if *k >= per_parent {
                continue;
            }
            let key = ((n.pos[0] * 200.0) as i64, (n.pos[1] * 200.0) as i64, (n.pos[2] * 200.0) as i64);
            if !seen.insert(key) {
                continue;
            }
            *k += 1;
            next_beam.push(n);
        }
        if next_beam.is_empty() {
            eprintln!("beam died at step {step}");
            break;
        }
        beam = next_beam;
        step += 1;
        let b = &beam[0];
        let line = format!(
            "step {step:3} t {:5} | best v {:.3} committed y {:.2} contact {} stuck {} over {} fin {} | rollout y {:.2} over {} fin {} | {:.1}s",
            t0 + b.tape.len() as i64 * 10,
            b.value,
            b.committed.y_max,
            b.committed.contact_ms,
            b.committed.stuck,
            b.committed.over_ms,
            b.committed.finish_ms,
            b.rollout.y_max,
            b.rollout.over_ms,
            b.rollout.finish_ms,
            start.elapsed().as_secs_f64()
        );
        eprintln!("{line}");
        writeln!(log, "{line}").unwrap();
    }
    // best node: commit its tape (+ neutral after) and evaluate it end to end
    beam.sort_by(|x, y| y.value.partial_cmp(&x.value).unwrap());
    let b = &beam[0];
    let mut full = b.tape.clone();
    let rollout_ticks = (a.num::<i64>("final-tail-ms", 6000) / script::TICK_MS) as usize;
    for _ in 0..rollout_ticks {
        full.push((true, false, 0));
    }
    let tape = KeyTape { start_ms: t0, ticks: full };
    let mut w = Worker::new(&mut base, &prefix).unwrap();
    let o = w.eval(&tape, &EvalOpts { limit_ms: 26000, contact_deadline_ms: 99999, trace: false }, None);
    println!("FINAL {}\n{}", Outcome::header(), o.row());
    let text = std::fs::read_to_string(a.req("prefix-script")).unwrap();
    let mut script_out = String::new();
    for line in text.lines() {
        let t = line.split_whitespace().next().unwrap_or("");
        let ms = (t.parse::<f64>().unwrap_or(0.0) * 1000.0).round() as i64;
        if ms < t0 {
            script_out.push_str(line);
            script_out.push('\n');
        }
    }
    script_out.push_str(&format!("# keyboard from {} (tmnf-lift beam)\n", script::fmt_time(t0)));
    let ts = script::fmt_time(t0);
    script_out.push_str(&format!("{ts} rel left\n{ts} rel right\n{ts} steer 0\n{ts} press up\n{ts} rel down\n"));
    script_out.push_str(&KeyTape { start_ms: t0, ticks: tape.ticks.clone() }.to_script((true, false, 0)));
    if let Some(p) = a.get("best-script") {
        std::fs::write(p, script_out).unwrap();
    }
}

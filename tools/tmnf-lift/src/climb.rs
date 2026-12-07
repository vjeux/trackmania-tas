//! Search for keyboard tapes (after a human prefix) that climb the wall, get
//! over it and finish: island hill-climbing over segment tapes.
use crate::bench::*;
use crate::fv::*;
use crate::script::{self, KeyTape};
use crate::{die, Args};
use std::io::Write;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seg {
    pub ticks: u16,
    pub acc: bool,
    pub brk: bool,
    pub steer: i8,
}

#[derive(Clone, Debug)]
pub struct SegTape {
    pub start_ms: i64,
    pub segs: Vec<Seg>,
}

impl SegTape {
    pub fn total_ticks(&self) -> usize {
        self.segs.iter().map(|s| s.ticks as usize).sum()
    }
    /// Expand to a per-tick tape; past the segments: accelerate only.
    pub fn tape(&self, len_ticks: usize) -> KeyTape {
        let mut ticks = Vec::with_capacity(len_ticks);
        for s in &self.segs {
            for _ in 0..s.ticks {
                ticks.push((s.acc, s.brk, s.steer));
            }
        }
        while ticks.len() < len_ticks {
            ticks.push((true, false, 0));
        }
        ticks.truncate(len_ticks.max(self.total_ticks()));
        KeyTape { start_ms: self.start_ms, ticks }
    }
    pub fn normalize(&mut self) {
        let mut out: Vec<Seg> = Vec::with_capacity(self.segs.len());
        for s in self.segs.drain(..) {
            if s.ticks == 0 {
                continue;
            }
            if let Some(l) = out.last_mut() {
                if l.acc == s.acc && l.brk == s.brk && l.steer == s.steer {
                    l.ticks += s.ticks;
                    continue;
                }
            }
            out.push(s);
        }
        self.segs = out;
    }
    pub fn random(r: &mut Rng, start_ms: i64, window_ticks: usize) -> SegTape {
        let mut segs = Vec::new();
        let mut total = 0usize;
        while total < window_ticks {
            let t = r.range(3, 50) as usize;
            segs.push(Seg { ticks: t as u16, acc: r.f() < 0.92, brk: r.f() < 0.3, steer: r.range(-1, 1) as i8 });
            total += t;
        }
        let mut st = SegTape { start_ms, segs };
        st.normalize();
        st
    }
    pub fn mutate(&self, r: &mut Rng, window_ticks: usize) -> SegTape {
        let mut m = self.clone();
        let n_mut = 1 + (r.next() % 3) as usize;
        for _ in 0..n_mut {
            if m.segs.is_empty() {
                m.segs.push(Seg { ticks: 10, acc: true, brk: false, steer: 0 });
            }
            let i = (r.next() % m.segs.len() as u64) as usize;
            match r.next() % 7 {
                0 => {
                    let s = &mut m.segs[i];
                    s.steer = loop {
                        let v = r.range(-1, 1) as i8;
                        if v != s.steer {
                            break v;
                        }
                    };
                }
                1 => m.segs[i].brk = !m.segs[i].brk,
                2 => {
                    if r.f() < 0.3 {
                        m.segs[i].acc = !m.segs[i].acc
                    } else {
                        m.segs[i].brk = !m.segs[i].brk
                    }
                }
                3 | 4 => {
                    // move the boundary after segment i
                    if i + 1 < m.segs.len() {
                        let d = r.range(-6, 6);
                        let a = m.segs[i].ticks as i64 + d;
                        let b = m.segs[i + 1].ticks as i64 - d;
                        if a >= 1 && b >= 1 {
                            m.segs[i].ticks = a as u16;
                            m.segs[i + 1].ticks = b as u16;
                        }
                    }
                }
                5 => {
                    // split segment i with a new key state in the middle
                    let s = m.segs[i];
                    if s.ticks >= 3 {
                        let cut = r.range(1, s.ticks as i64 - 1) as u16;
                        let len = r.range(1, (s.ticks - cut) as i64) as u16;
                        let mid = Seg { ticks: len, acc: s.acc, brk: if r.f() < 0.5 { !s.brk } else { s.brk }, steer: r.range(-1, 1) as i8 };
                        let tail = Seg { ticks: s.ticks - cut - len, ..s };
                        m.segs[i].ticks = cut;
                        m.segs.insert(i + 1, mid);
                        m.segs.insert(i + 2, tail);
                    }
                }
                _ => {
                    // shift everything after segment i in time (grow/shrink segment i)
                    let d = r.range(-5, 5);
                    let a = m.segs[i].ticks as i64 + d;
                    if a >= 1 {
                        m.segs[i].ticks = a as u16;
                    }
                }
            }
        }
        // keep the window length
        let mut total = m.total_ticks();
        while total > window_ticks && !m.segs.is_empty() {
            let excess = total - window_ticks;
            let l = m.segs.last_mut().unwrap();
            if (l.ticks as usize) > excess {
                l.ticks -= excess as u16;
            } else {
                m.segs.pop();
            }
            total = m.total_ticks();
        }
        if total < window_ticks {
            m.segs.push(Seg { ticks: (window_ticks - total) as u16, acc: true, brk: false, steer: 0 });
        }
        m.normalize();
        m
    }
    pub fn to_line(&self) -> String {
        self.segs.iter().map(|s| format!("{}{}{}{}", s.ticks, if s.acc { "A" } else { "a" }, if s.brk { "B" } else { "b" }, match s.steer { -1 => "L", 1 => "R", _ => "N" })).collect::<Vec<_>>().join(" ")
    }
    pub fn from_line(start_ms: i64, line: &str) -> Result<SegTape, String> {
        let mut segs = Vec::new();
        for tok in line.split_whitespace() {
            let n: String = tok.chars().take_while(|c| c.is_ascii_digit()).collect();
            let rest: Vec<char> = tok[n.len()..].chars().collect();
            if rest.len() != 3 {
                return Err(format!("bad segment '{tok}'"));
            }
            segs.push(Seg {
                ticks: n.parse().map_err(|_| format!("bad segment '{tok}'"))?,
                acc: rest[0] == 'A',
                brk: rest[1] == 'B',
                steer: match rest[2] {
                    'L' => -1,
                    'R' => 1,
                    _ => 0,
                },
            });
        }
        Ok(SegTape { start_ms, segs })
    }
}

pub fn score(o: &Outcome) -> f64 {
    let mut s = o.y_max.min(82.0) as f64 + 0.002 * o.stuck_ticks as f64 + 2.0 * o.over_progress.min(6.0) as f64;
    if o.over_ms >= 0 {
        s += 20.0 + (20000 - o.over_ms) as f64 / 1000.0;
    }
    if o.finish_ms >= 0 {
        s += 50.0 + (24000 - o.finish_ms) as f64 / 100.0;
    }
    s
}

pub fn cmd_climb(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let prefix = crate::approach::load_prefix(a, &base);
    let threads: usize = a.num("threads", 38);
    let seconds: f64 = a.num("seconds", 120.0);
    let window_ticks: usize = a.num("window-ticks", 600);
    let len_ticks: usize = a.num("tape-ticks", 950);
    let temp0: f64 = a.num("temp", 0.5);
    let seed: u64 = a.num("seed", 1);
    let opts = EvalOpts { limit_ms: a.num("limit-ms", 21500), contact_deadline_ms: a.num("contact-deadline", 15500), trace: false };
    let t0 = prefix.cut_user_ms;
    let seeds: Vec<SegTape> = match a.get("seed-tapes") {
        Some(p) => std::fs::read_to_string(p).unwrap().lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).map(|l| SegTape::from_line(t0, l.split('\t').last().unwrap()).unwrap()).collect(),
        None => vec![],
    };
    let mut workers: Vec<Worker> = (0..threads).map(|_| Worker::new(&mut base, &prefix).unwrap()).collect();
    let best: Mutex<(f64, SegTape, Outcome)> = Mutex::new((f64::MIN, SegTape { start_ms: t0, segs: vec![] }, Outcome::default()));
    let log: Mutex<std::io::BufWriter<std::fs::File>> = Mutex::new(std::io::BufWriter::new(std::fs::File::create(a.req("out")).unwrap()));
    let start = std::time::Instant::now();
    let evals = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|sc| {
        for (k, w) in workers.iter_mut().enumerate() {
            let best = &best;
            let log = &log;
            let seeds = &seeds;
            let opts = &opts;
            let evals = &evals;
            sc.spawn(move || {
                let mut r = Rng((seed * 1_000_003 + k as u64 * 7919) | 1);
                let mut cur = if !seeds.is_empty() { seeds[k % seeds.len()].clone() } else { SegTape::random(&mut r, t0, window_ticks) };
                let mut cur_o = w.eval(&cur.tape(len_ticks), opts, None);
                let mut cur_s = score(&cur_o);
                let mut since = 0usize;
                while start.elapsed().as_secs_f64() < seconds {
                    let frac = start.elapsed().as_secs_f64() / seconds;
                    let temp = temp0 * (1.0 - frac).max(0.02);
                    let cand = cur.mutate(&mut r, window_ticks);
                    let o = w.eval(&cand.tape(len_ticks), opts, None);
                    evals.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let s = score(&o);
                    since += 1;
                    if s >= cur_s || r.f() < ((s - cur_s) / temp).exp() {
                        cur = cand;
                        cur_s = s;
                        cur_o = o;
                    }
                    {
                        let mut b = best.lock().unwrap();
                        if cur_s > b.0 + 1e-9 {
                            *b = (cur_s, cur.clone(), cur_o);
                            let line = format!("{:.1}s\tisland {k}\tscore {:.3}\t{}\t{}", start.elapsed().as_secs_f64(), cur_s, cur_o.row(), cur.to_line());
                            eprintln!("{line}");
                            let mut l = log.lock().unwrap();
                            writeln!(l, "{line}").unwrap();
                            l.flush().unwrap();
                        }
                        // stagnating islands restart from the global best now and then
                        if since > 3000 && r.f() < 0.001 {
                            cur = b.1.clone();
                            cur_s = b.0;
                            cur_o = b.2;
                            since = 0;
                        }
                    }
                }
            });
        }
    });
    let b = best.lock().unwrap();
    println!("evals {} in {:.0} s", evals.load(std::sync::atomic::Ordering::Relaxed), start.elapsed().as_secs_f64());
    println!("BEST score {:.3}\n{}\n{}\n{}", b.0, Outcome::header(), b.2.row(), b.1.to_line());
    let script_text = b.1.tape(len_ticks).to_script(prefix.keys);
    if let Some(p) = a.get("best-script") {
        std::fs::write(p, script_text).unwrap();
    }
    let _ = script::TICK_MS;
}

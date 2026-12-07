//! Human keyboard programs and their success rate under timing noise.
//! A program is what a player would do after the checkpoint: keep the
//! steering they had, press left, start braking, counter-steer right while
//! braking, optionally tap left again, release the brake (the climb trigger),
//! then accelerate only. Every press/release lasts at least `min_ms`.
//! The objective is the fraction of jittered copies (each key time shifted by
//! normal noise of `sigma` ms) that still lift, reach the top, get over.
use crate::bench::*;
use crate::fv::*;
use crate::script::{self, KeyTape};
use crate::{die, Args};
use std::io::Write;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HProg {
    pub t_left: i64,
    pub left_ms: i64,
    pub t_brake: i64,
    pub t_right: i64,
    pub right_ms: i64,
    pub t_left2: i64,
    pub left2_ms: i64,
    pub t_release: i64,
}

impl HProg {
    pub fn row(&self) -> String {
        format!("{},{},{},{},{},{},{},{}", self.t_left, self.left_ms, self.t_brake, self.t_right, self.right_ms, self.t_left2, self.left2_ms, self.t_release)
    }
    pub fn parse(s: &str) -> HProg {
        let n: Vec<i64> = s.split(',').map(|v| v.trim().parse().unwrap()).collect();
        HProg { t_left: n[0], left_ms: n[1], t_brake: n[2], t_right: n[3], right_ms: n[4], t_left2: n[5], left2_ms: n[6], t_release: n[7] }
    }
    /// The key events (ms after the cut): (time, which, pressed). which: 0 left, 1 right, 2 brake.
    pub fn events(&self, keys0: (bool, bool, i8)) -> Vec<(i64, u8, bool)> {
        let mut v = Vec::new();
        if keys0.2 == 1 {
            v.push((self.t_left, 1, false));
        }
        v.push((self.t_left, 0, true));
        v.push((self.t_left + self.left_ms, 0, false));
        v.push((self.t_brake, 2, true));
        v.push((self.t_right, 1, true));
        v.push((self.t_right + self.right_ms, 1, false));
        if self.left2_ms > 0 {
            v.push((self.t_left2, 0, true));
            v.push((self.t_left2 + self.left2_ms, 0, false));
        }
        v.push((self.t_release, 2, false));
        v
    }
    pub fn valid(&self, min_ms: i64) -> bool {
        let ok_len = self.left_ms >= min_ms && self.right_ms >= min_ms && (self.left2_ms == 0 || self.left2_ms >= min_ms);
        let order = self.t_left >= 0
            && self.t_right >= self.t_left + self.left_ms + min_ms.min(10)
            && self.t_brake >= 0
            && self.t_release >= self.t_brake + min_ms
            && self.t_release >= self.t_right + self.right_ms
            && (self.left2_ms == 0 || (self.t_left2 >= self.t_right + self.right_ms + 10 && self.t_left2 + self.left2_ms <= self.t_release));
        ok_len && order
    }
    pub fn mutate(&self, r: &mut Rng, min_ms: i64) -> HProg {
        loop {
            let mut p = *self;
            let n = 1 + (r.next() % 3) as usize;
            for _ in 0..n {
                let d = r.range(-10, 10) * 10;
                match r.next() % 9 {
                    0 => p.t_left += d,
                    1 => p.left_ms += d,
                    2 => p.t_brake += d,
                    3 => p.t_right += d,
                    4 => p.right_ms += d,
                    5 => p.t_left2 += d,
                    6 => {
                        p.left2_ms = if p.left2_ms == 0 && r.f() < 0.5 { min_ms } else if r.f() < 0.1 { 0 } else { (p.left2_ms + d).max(0) }
                    }
                    7 => p.t_release += d,
                    _ => {
                        // shift the whole program
                        p.t_left += d;
                        p.t_brake += d;
                        p.t_right += d;
                        p.t_left2 += d;
                        p.t_release += d;
                    }
                }
            }
            if p.valid(min_ms) {
                return p;
            }
        }
    }
    /// Per-tick keys for a jittered copy (shifts in ms per event, same order as events()).
    pub fn tape(&self, cut: i64, keys0: (bool, bool, i8), shifts: &[i64], len_ticks: usize) -> KeyTape {
        let evs: Vec<(i64, u8, bool)> = self.events(keys0).iter().enumerate().map(|(k, e)| ((e.0 + shifts.get(k).copied().unwrap_or(0)).max(0), e.1, e.2)).collect();
        let mut sorted = evs.clone();
        sorted.sort_by_key(|e| e.0);
        let (mut l, mut rr, mut b) = (false, keys0.2 == 1, false);
        let mut ticks = Vec::with_capacity(len_ticks);
        let mut k = 0usize;
        for i in 0..len_ticks as i64 {
            let t = i * script::TICK_MS;
            while k < sorted.len() && sorted[k].0 <= t {
                match sorted[k].1 {
                    0 => l = sorted[k].2,
                    1 => rr = sorted[k].2,
                    _ => b = sorted[k].2,
                }
                k += 1;
            }
            // a pressed left wins over right, as ForeverTAS folds both keys
            let steer = if l { -1 } else if rr { 1 } else { 0 };
            ticks.push((true, b, steer));
        }
        KeyTape { start_ms: cut, ticks }
    }
    pub fn script_lines(&self, cut: i64, keys0: (bool, bool, i8)) -> String {
        let mut evs = self.events(keys0);
        evs.sort_by_key(|e| e.0);
        let mut s = String::new();
        for (t, w, p) in evs {
            let key = ["left", "right", "down"][w as usize];
            s.push_str(&format!("{} {} {}\n", script::fmt_time(cut + t), if p { "press" } else { "rel" }, key));
        }
        s
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RobStats {
    pub n: u32,
    pub lift: u32,
    pub top: u32,
    pub over: u32,
    pub finish: u32,
    pub y0: f32,
    pub x0: f32,
    pub prog0: f32,
    pub fin0: i64,
    pub sum_y: f64,
}

pub fn rob_score(s: &RobStats) -> f64 {
    let n = s.n.max(1) as f64;
    5.0 * (s.sum_y / n - 64.0).max(0.0) + 100.0 * (s.lift as f64 / n) + 200.0 * (s.top as f64 / n) + 400.0 * (s.over as f64 / n) + 800.0 * (s.finish as f64 / n) + s.y0 as f64 + 2.0 * s.prog0.min(6.0) as f64 + 0.05 * (s.x0 - 380.0).clamp(0.0, 40.0) as f64
}

pub fn evaluate(w: &mut Worker, p: &HProg, jitters: &[Vec<i64>], len_ticks: usize, opts: &EvalOpts) -> RobStats {
    let cut = w.prefix.cut_user_ms;
    let keys0 = w.prefix.keys;
    let mut st = RobStats { fin0: -1, ..Default::default() };
    let o0 = w.eval(&p.tape(cut, keys0, &[], len_ticks), opts, None);
    st.y0 = o0.y_max;
    st.x0 = o0.x_at_ymax;
    st.prog0 = o0.over_progress;
    st.fin0 = o0.finish_ms;
    for j in jitters {
        let o = w.eval(&p.tape(cut, keys0, j, len_ticks), opts, None);
        st.n += 1;
        st.sum_y += o.y_max.max(64.0) as f64;
        st.lift += (o.y_max >= 70.0) as u32;
        st.top += (o.y_max >= 79.0) as u32;
        st.over += (o.over_ms >= 0) as u32;
        st.finish += (o.finish_ms >= 0) as u32;
    }
    st
}

pub fn jitter_set(seed: u64, count: usize, events: usize, sigma: f64) -> Vec<Vec<i64>> {
    let mut r = Rng(seed | 1);
    (0..count)
        .map(|_| {
            (0..events)
                .map(|_| {
                    let u1 = r.f().max(1e-12);
                    let u2 = r.f();
                    let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
                    ((z * sigma / 10.0).round() as i64) * 10
                })
                .collect()
        })
        .collect()
}

pub fn cmd_robclimb(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let prefix = crate::approach::load_prefix(a, &base);
    let threads: usize = a.num("threads", 38);
    let seconds: f64 = a.num("seconds", 300.0);
    let sigma: f64 = a.num("sigma", 20.0);
    let k: usize = a.num("jitters", 24);
    let min_ms: i64 = a.num("min-ms", 60);
    let len_ticks: usize = a.num("tape-ticks", 1000);
    let opts = EvalOpts { limit_ms: a.num("limit-ms", 22500), contact_deadline_ms: 15500, trace: false };
    let seeds: Vec<HProg> = a.req("seed-progs").split(';').map(HProg::parse).collect();
    let jitters = jitter_set(a.num("jitter-seed", 77u64), k, 10, sigma);
    let mut workers: Vec<Worker> = (0..threads).map(|_| Worker::new(&mut base, &prefix).unwrap()).collect();
    let best = std::sync::Mutex::new((f64::MIN, HProg::default(), RobStats::default()));
    let log = std::sync::Mutex::new(std::io::BufWriter::new(std::fs::File::create(a.req("out")).unwrap()));
    let start = std::time::Instant::now();
    std::thread::scope(|sc| {
        for (i, w) in workers.iter_mut().enumerate() {
            let (seeds, best, log, jitters, opts) = (&seeds, &best, &log, &jitters, &opts);
            sc.spawn(move || {
                let mut r = Rng((i as u64 + 11) * 0x9E3779B97F4A7C15 | 1);
                let mut cur = seeds[i % seeds.len()];
                if !cur.valid(min_ms) {
                    cur = cur.mutate(&mut r, min_ms);
                }
                let mut cur_s = evaluate(w, &cur, jitters, len_ticks, opts);
                let mut cur_v = rob_score(&cur_s);
                while start.elapsed().as_secs_f64() < seconds {
                    let cand = cur.mutate(&mut r, min_ms);
                    let cs = evaluate(w, &cand, jitters, len_ticks, opts);
                    let cv = rob_score(&cs);
                    if cv >= cur_v {
                        cur = cand;
                        cur_s = cs;
                        cur_v = cv;
                    }
                    let mut b = best.lock().unwrap();
                    if cur_v > b.0 + 1e-9 {
                        *b = (cur_v, cur, cur_s);
                        let line = format!(
                            "{:.0}s isl {i} score {:.1} | jittered sigma {sigma}ms n={} mean y {:.2}: lift {} top {} over {} finish {} | unjittered y {:.2} x {:.1} prog {:.2} fin {} | prog {}",
                            start.elapsed().as_secs_f64(), cur_v, cur_s.n, cur_s.sum_y / cur_s.n.max(1) as f64, cur_s.lift, cur_s.top, cur_s.over, cur_s.finish, cur_s.y0, cur_s.x0, cur_s.prog0, cur_s.fin0, cur.row()
                        );
                        eprintln!("{line}");
                        let mut l = log.lock().unwrap();
                        writeln!(l, "{line}").unwrap();
                        l.flush().unwrap();
                    }
                }
            });
        }
    });
    let b = best.lock().unwrap();
    println!("BEST {} score {:.1} {:?}", b.1.row(), b.0, b.2);
    println!("{}", b.1.script_lines(prefix.cut_user_ms, prefix.keys));
}

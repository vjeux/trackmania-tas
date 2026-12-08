//! `cue-eval`: how well the overlay's live "LET GO" light predicts a climb.
//! Reads `study` release logs (one row per 20 ms the front-left wheel is on
//! the wall, with what happened when the brake was let go there), finds the
//! first moment of each attempt where the light would turn green, and scores
//! letting go then, and 0.1 / 0.2 / 0.3 s later (a human's reaction).
use crate::{die, Args};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
struct Row {
    t: i64,
    kmh: f32,
    vy: f32,
    angle: f32,
    slip: bool,
    others: u32,
    y_max: f32,
}

/// The angle band the release needs at this speed (coach.rs rule).
pub fn angle_ok(angle: f32, kmh: f32) -> bool {
    let slow = (55.0..=60.5).contains(&angle);
    let fast = (45.0..=50.5).contains(&angle);
    if kmh < 100.0 {
        slow
    } else if kmh >= 105.0 {
        fast
    } else {
        slow || fast
    }
}

fn green(r: &Row, vy_slow: f32, vy_fast: f32) -> bool {
    let thr = if r.kmh < 102.5 { vy_slow } else { vy_fast };
    !r.slip && r.others == 0 && angle_ok(r.angle, r.kmh) && r.vy >= thr
}

pub fn cmd_cue_eval(a: &Args) {
    let mut attempts: BTreeMap<(String, i64), Vec<Row>> = BTreeMap::new();
    for path in a.req("releases").split(',') {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| die(&format!("{path}: {e}")));
        let mut lines = text.lines();
        let h: Vec<&str> = lines.next().unwrap_or("").split('\t').collect();
        let c = |n: &str| h.iter().position(|x| *x == n).unwrap_or_else(|| die(&format!("no column {n}")));
        let (ci, cf, ct, ck, cv, ca, cs, cw, cy) = (c("id"), c("family"), c("t"), c("kmh"), c("vy"), c("angle"), c("fl_slip"), c("wheels"), c("y_max"));
        for l in lines {
            let f: Vec<&str> = l.split('\t').collect();
            let p = |i: usize| f[i].parse::<f64>().unwrap_or(f64::NAN);
            let w = p(cw) as u32;
            attempts.entry((f[cf].to_string(), p(ci) as i64)).or_default().push(Row {
                t: p(ct) as i64,
                kmh: p(ck) as f32,
                vy: p(cv) as f32,
                angle: p(ca) as f32,
                slip: p(cs) >= 0.5,
                others: (w & 0b1110).count_ones(),
                y_max: p(cy) as f32,
            });
        }
    }
    for rows in attempts.values_mut() {
        rows.sort_by_key(|r| r.t);
    }
    let climbable = attempts.values().filter(|rs| rs.iter().any(|r| r.y_max >= 70.0)).count();
    println!("{} attempts, {} of them with at least one release moment that climbs (>= 70 m)", attempts.len(), climbable);
    println!("\nvy_slow vy_fast | attempts lit (climbable ones lit) | climb >= 70 m if you let go at +0 / +0.1 / +0.2 / +0.3 s | top >= 79 m at +0 / +0.2 s | light on for (median s)");
    let grid: Vec<(f32, f32)> = a
        .get("grid")
        .unwrap_or("2:2,3:3,3:5,4:5,4:6,4:6.5,5:6.5,4:7,5:7")
        .split(',')
        .map(|p| {
            let (s, f) = p.split_once(':').unwrap();
            (s.parse().unwrap(), f.parse().unwrap())
        })
        .collect();
    for (vs, vf) in grid {
        let mut lit = 0usize;
        let mut lit_climbable = 0usize;
        let mut lift = [0usize; 4];
        let mut top = [0usize; 2];
        let mut on_ms: Vec<i64> = Vec::new();
        for rs in attempts.values() {
            let Some(i0) = rs.iter().position(|r| green(r, vs, vf)) else { continue };
            lit += 1;
            if rs.iter().any(|r| r.y_max >= 70.0) {
                lit_climbable += 1;
            }
            let t0 = rs[i0].t;
            let end = rs[i0..].iter().position(|r| !green(r, vs, vf)).map(|k| rs[i0 + k].t).unwrap_or(rs.last().unwrap().t + 20);
            on_ms.push(end - t0);
            for (k, d) in [0i64, 100, 200, 300].iter().enumerate() {
                // the first logged moment at or after t0 + d; none = the wheel had left the wall
                if let Some(r) = rs.iter().find(|r| r.t >= t0 + d && r.t < t0 + d + 20) {
                    if r.y_max >= 70.0 {
                        lift[k] += 1;
                    }
                    if k == 0 && r.y_max >= 79.0 {
                        top[0] += 1;
                    }
                    if k == 2 && r.y_max >= 79.0 {
                        top[1] += 1;
                    }
                }
            }
        }
        on_ms.sort();
        let med = on_ms.get(on_ms.len() / 2).copied().unwrap_or(0);
        let pct = |k: usize| if lit == 0 { 0.0 } else { 100.0 * k as f64 / lit as f64 };
        println!(
            "{:>7} {:>7} | {:>6} ({:>4} of {}) | {:>5.1}% {:>5.1}% {:>5.1}% {:>5.1}% | {:>5.1}% {:>5.1}% | {:.2}",
            vs, vf, lit, lit_climbable, climbable, pct(lift[0]), pct(lift[1]), pct(lift[2]), pct(lift[3]), pct(top[0]), pct(top[1]), med as f64 / 1000.0
        );
    }
}

//! `tmbeam lab`: put the car anywhere, moving any way, and read what the
//! reactor does to it. The state (reactor on, engine running) comes from one of
//! our own runs at `--at`; the pose is then replaced.
//!
//!   --tape G --at T --spot x,y0,z   y0 = height of the car standing there
//!   --yaw deg   --sweep NAME=a,b,c (repeatable): h, vy, v, pitch, roll, slip

use crate::search::axis;
use crate::{die, Args};
use forkoracle::inject::BodyState;
use forkoracle::inproc::*;

fn mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

/// yaw about up, then pitch (nose up positive), then roll.
pub fn quat(yaw: f32, pitch: f32, roll: f32) -> [f32; 4] {
    let h = |d: f32| (d.to_radians() * 0.5).sin_cos();
    let ((sy, cy), (sp, cp), (sr, cr)) = (h(yaw), h(-pitch), h(roll));
    mul(mul([cy, 0.0, sy, 0.0], [cp, sp, 0.0, 0.0]), [cr, 0.0, 0.0, sr])
}

pub fn run(a: &Args) {
    let mut p = crate::pool(a, 4);
    let from = p.from;
    let tape = crate::phys::load(a.need("--tape"), from);
    let at: usize = a.num("--at", 1130);
    p.acts()[..at].copy_from_slice(&tape[..at]);
    let s0 = p.run(&[Job { parent: NONE, out: 1, from: from as u32, n: at as u32, acts: 0, trace: NONE, ..Job::NEW }])[0];
    println!("state from tick {at}: reactor r{}{}, at {:?}, {:?} m/s", s0.flags >> 8 & 3, s0.flags >> 10 & 3, s0.p, s0.v);
    let n: usize = a.num("--ticks", 6);
    let k = at;
    let menu = [("gas", 1u32 << 8), ("none", 0), ("brake", 2 << 8), ("both", 3 << 8)];
    for (i, m) in menu.iter().enumerate() {
        p.acts()[k + i * n..k + (i + 1) * n].fill(m.1);
    }
    // Control: the car put exactly where it already is must drive on unchanged.
    let same = BodyState { pos: s0.p, quat_wxyz: s0.q, vel: s0.v, ang_vel: s0.w };
    p.set_pose(0, &same);
    let j = |pose: u32, m: usize| Job { parent: 1, out: NONE, from: (from + at) as u32, n: n as u32, acts: (k + m * n) as u32, trace: NONE, pose, ..Job::NEW };
    let c = p.run(&[j(NONE, 0), j(0, 0)]);
    println!("control, the pose it already has: {}", if c[0].p == c[1].p && c[0].v == c[1].v && c[0].q == c[1].q { "identical" } else { "DIFFERS" });
    let spot: Vec<f32> = a.need("--spot").split(',').map(|x| x.parse().unwrap_or_else(|_| die("--spot x,y,z"))).collect();
    let yaw: f32 = a.num("--yaw", -90.0);
    let mut sw: Vec<(String, Vec<f32>)> = Vec::new();
    for s in a.all("--sweep") {
        let (n, v) = s.split_once('=').unwrap_or_else(|| die("--sweep name=a,b"));
        sw.push((n.to_string(), v.split(',').map(|x| x.parse().unwrap_or_else(|_| die("sweep value"))).collect()));
    }
    let get = |idx: &[usize], name: &str, d: f32| sw.iter().position(|s| s.0 == name).map(|i| sw[i].1[idx[i]]).unwrap_or(d);
    let total: usize = sw.iter().map(|s| s.1.len()).product();
    let mut jobs = Vec::new();
    let mut rows = Vec::new();
    for t in 0..total {
        let mut idx = Vec::new();
        let mut r = t;
        for s in sw.iter().rev() {
            idx.push(r % s.1.len());
            r /= s.1.len();
        }
        idx.reverse();
        let (h, vy, v) = (get(&idx, "h", a.num("--h", 2.0)), get(&idx, "vy", a.num("--vy", 0.0)), get(&idx, "v", a.num("--v", 100.0)));
        let (pi, ro, sl) = (get(&idx, "pitch", a.num("--pitch", 0.0)), get(&idx, "roll", a.num("--roll", 0.0)), get(&idx, "slip", a.num("--slip", 0.0)));
        let dir = (yaw + sl).to_radians();
        let st = BodyState { pos: [spot[0], spot[1] + h, spot[2]], quat_wxyz: quat(yaw, pi, ro), vel: [dir.sin() * v, vy, dir.cos() * v], ang_vel: [0.0; 3] };
        p.set_pose(1 + t, &st);
        for m in 0..menu.len() {
            jobs.push(j(1 + t as u32, m));
        }
        rows.push((idx, st));
    }
    // `--sweep age=..`: seconds since the reactor first felt the ground, the
    // clock at +0x13c8 that its push near a surface fades with.
    if sw.iter().any(|s| s.0 == "age") {
        let now = p.race_start() as i64 + 10 * at as i64;
        println!("clock at tick {at}: {now}");
        for (t, (idx, _)) in rows.iter().enumerate() {
            let age = get(idx, "age", 0.0);
            p.set_patch(1 + t, &[(0x13c8 / 4, if age < 0.0 { 0 } else { (now - (age * 1000.0) as i64) as u32 })]);
        }
        for (i, j) in jobs.iter_mut().enumerate() {
            j.patch = 1 + (i / menu.len()) as u32;
        }
    }
    let res = p.run(&jobs);
    println!("{:>30} | push along the car's nose / up (gravity taken out), m/s2", "");
    for (t, (idx, st)) in rows.iter().enumerate() {
        let label: Vec<String> = sw.iter().zip(idx).map(|(s, &i)| format!("{} {:5.1}", s.0, s.1[i])).collect();
        let mut line = format!("{:>30} |", label.join("  "));
        for m in 0..menu.len() {
            let r = &res[t * menu.len() + m];
            let dt = r.ticks as f32 * 0.01;
            let ac: [f32; 3] = std::array::from_fn(|i| (r.v[i] - st.vel[i]) / dt + if i == 1 { 25.0 } else { 0.0 });
            let dot = |x: [f32; 3]| ac[0] * x[0] + ac[1] * x[1] + ac[2] * x[2];
            line += &format!("  {} {:6.1} /{:6.1}{}", menu[m].0, dot(axis(&st.quat_wxyz, 2)), dot(axis(&st.quat_wxyz, 1)), if r.flags & 15 != 0 { "*" } else { " " });
        }
        println!("{line}");
    }
    println!("* = wheels touching at the end");
    // Each input held from the first pose of the sweep: how the car turns.
    let spin: usize = a.num("--spin", 0);
    if spin > 0 {
        let k2 = k + menu.len() * n;
        let mut jobs = Vec::new();
        let mut names = Vec::new();
        for (t, (idx, _)) in rows.iter().enumerate() {
            for (name, g) in menu {
                for s in [-127i8, 0, 127] {
                    let at0 = k2 + names.len() % 12 * spin;
                    p.acts()[at0..at0 + spin].fill(g | s as u8 as u32);
                    let label: Vec<String> = sw.iter().zip(idx).map(|(s, &i)| format!("{} {:5.1}", s.0, s.1[i])).collect();
                    jobs.push(Job { parent: 1, out: NONE, from: (from + at) as u32, n: spin as u32, acts: at0 as u32, trace: (names.len() * spin) as u32, pose: 1 + t as u32, ..Job::NEW });
                    names.push(format!("{} {name:5} {s:4}", label.join(" ")));
                }
            }
        }
        let res = p.run(&jobs);
        let step = a.num("--step", 10usize);
        println!("yaw / pitch (nose up +) / roll, degrees, relative yaw to the start heading; speed km/h; every {step} ticks");
        for (i, name) in names.iter().enumerate() {
            let mut line = format!("{name} |");
            for q in (step..=res[i].ticks as usize).step_by(step) {
                let s = p.trace()[i * spin + q - 1];
                let d = crate::drive::deg(&s.q);
                let y = (d[0] - yaw + 540.0).rem_euclid(360.0) - 180.0;
                line += &format!(" {y:4.0}/{:3.0}/{:4.0} {:3.0}{}", d[1], d[2], crate::search::speed(&s) * 3.6, if s.flags & 15 != 0 { "*" } else { " " });
            }
            println!("{line}");
        }
        return;
    }
    let follow: usize = a.num("--follow", 0);
    if follow == 0 {
        return;
    }
    // Gas alone, wheels straight: what the car does with it over time.
    let k2 = k + menu.len() * n;
    p.acts()[k2..k2 + follow].fill(1 << 8);
    let jobs: Vec<Job> = (0..rows.len()).map(|t| Job { parent: 1, out: NONE, from: (from + at) as u32, n: follow as u32, acts: k2 as u32, trace: (t * follow) as u32, pose: 1 + t as u32, ..Job::NEW }).collect();
    let res = p.run(&jobs);
    println!("gas held, straight, for {:.2} s: speed km/h, height over the spot, nose angle (wheels down)", follow as f32 * 0.01);
    for (t, (idx, st)) in rows.iter().enumerate() {
        let label: Vec<String> = sw.iter().zip(idx).map(|(s, &i)| format!("{} {:5.1}", s.0, s.1[i])).collect();
        let v0 = (st.vel[0].powi(2) + st.vel[1].powi(2) + st.vel[2].powi(2)).sqrt() * 3.6;
        let mut line = format!("{:>30} | {v0:4.0}", label.join("  "));
        let step = a.num("--step", 10usize);
        for q in (step..=res[t].ticks as usize).step_by(step) {
            let s = p.trace()[t * follow + q - 1];
            line += &format!("  {:4.0} {:4.1} {:3.0}{}", crate::search::speed(&s) * 3.6, s.p[1] - spot[1], axis(&s.q, 2)[1].asin().to_degrees(), ["", "'", "\"", "3", "*"][(s.flags & 15).count_ones() as usize]);
        }
        println!("{line}");
    }
}

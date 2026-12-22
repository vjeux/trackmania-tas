//! `tmbeam probe --box NAME=x0,x1,dx,y0,y1,dy,z0,z1,dz ...`: where a gate really
//! triggers. The car is PUT at every point of a grid, barely moving, and two
//! ticks later we read what the engine credited. No route, no recording.
//!
//!   [--tape G --at T]   start from that state of one of our own runs (to have
//!                       a reactor on, or gates already taken)
//!   [--yaw deg] [--pitch deg] [--roll deg]

use crate::lab::quat;
use crate::{die, Args};
use forkoracle::inject::BodyState;
use forkoracle::inproc::*;
use std::collections::BTreeMap;

pub fn run(a: &Args) {
    let mut p = crate::pool(a, 4);
    let from = p.from;
    let at: usize = a.num("--at", 0);
    let mut parent = NONE;
    let mut before = Res::default();
    if at > 0 {
        let tape = crate::phys::load(a.need("--tape"), from);
        p.acts()[..at].copy_from_slice(&tape[..at]);
        before = p.run(&[Job { parent: NONE, out: 1, from: from as u32, n: at as u32, acts: 0, trace: NONE, ..Job::NEW }])[0];
        parent = 1;
    }
    let show = |r: &Res| format!("gates {} reactor {}{}", r.cps, r.flags >> 8 & 3, r.flags >> 10 & 3);
    println!("before: {}", show(&before));
    let q = quat(a.num("--yaw", 0.0), a.num("--pitch", 0.0), a.num("--roll", 0.0));
    p.acts()[at..at + 3].fill(0);
    for b in a.all("--box") {
        let (name, v) = b.split_once('=').unwrap_or_else(|| die("--box name=x0,x1,dx,..."));
        let v: Vec<f32> = v.split(',').map(|x| x.parse().unwrap_or_else(|_| die("--box number"))).collect();
        if v.len() != 9 {
            die::<()>("--box wants nine numbers");
        }
        let ax = |i: usize| -> Vec<f32> {
            let n = ((v[3 * i + 1] - v[3 * i]) / v[3 * i + 2]).round() as usize;
            (0..=n).map(|k| v[3 * i] + k as f32 * v[3 * i + 2]).collect()
        };
        let (xs, ys, zs) = (ax(0), ax(1), ax(2));
        let mut pts = Vec::new();
        for &x in &xs {
            for &y in &ys {
                for &z in &zs {
                    pts.push([x, y, z]);
                }
            }
        }
        let mut hits: BTreeMap<String, Vec<[f32; 3]>> = BTreeMap::new();
        for chunk in pts.chunks(200_000) {
            let jobs: Vec<Job> = chunk
                .iter()
                .enumerate()
                .map(|(i, &pos)| {
                    p.set_pose(i, &BodyState { pos, quat_wxyz: q, vel: [0.0; 3], ang_vel: [0.0; 3] });
                    Job { parent, out: NONE, from: (from + at) as u32, n: 2, acts: at as u32, trace: NONE, pose: i as u32, ..Job::NEW }
                })
                .collect();
            for (r, &pos) in p.run(&jobs).iter().zip(chunk) {
                if r.flags & OK == 0 {
                    hits.entry("(engine refused)".into()).or_default().push(pos);
                } else if show(r) != show(&before) {
                    hits.entry(show(r)).or_default().push(pos);
                }
            }
        }
        println!("{name}: {} points", pts.len());
        for (k, h) in &hits {
            let lo: [f32; 3] = std::array::from_fn(|i| h.iter().map(|p| p[i]).fold(f32::INFINITY, f32::min));
            let hi: [f32; 3] = std::array::from_fn(|i| h.iter().map(|p| p[i]).fold(f32::NEG_INFINITY, f32::max));
            let cells: f32 = (0..3).map(|i| ((hi[i] - lo[i]) / v[3 * i + 2]).round() + 1.0).product();
            println!("   {k}: x {:.1}..{:.1}  y {:.1}..{:.1}  z {:.1}..{:.1}   {} points, fills {:.0}% of that box", lo[0], hi[0], lo[1], hi[1], lo[2], hi[2], h.len(), 100.0 * h.len() as f32 / cells);
        }
    }
}

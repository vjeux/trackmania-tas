//! `tmbeam ground --x x0,x1,dx --z z0,z1,dz --from y1,y2,...`: the height of
//! what the car would land on, measured by dropping it. The engine's own
//! collision, so no offset, no missing model.
//!
//! One grid per starting height: what is under a roof shows from below it.
//! `--side yaw`: instead of down, shoot the car that way and print how far it
//! gets (walls), at each height of --from.

use crate::{die, Args};
use forkoracle::inject::BodyState;
use forkoracle::inproc::*;

pub fn axis3(s: &str) -> Vec<f32> {
    let v: Vec<f32> = s.split(',').map(|x| x.parse().unwrap_or_else(|_| die("a,b,step"))).collect();
    if v.len() != 3 {
        die::<()>("a,b,step");
    }
    let n = ((v[1] - v[0]) / v[2]).round() as usize;
    (0..=n).map(|k| v[0] + k as f32 * v[2]).collect()
}

pub fn run(a: &Args) {
    let mut p = crate::pool(a, 4);
    let from = p.from;
    let (xs, zs) = (axis3(a.need("--x")), axis3(a.need("--z")));
    let hs: Vec<f32> = a.need("--from").split(',').map(|x| x.parse().unwrap_or_else(|_| die("--from y,.."))).collect();
    let n: usize = a.num("--ticks", 180);
    let fall: f32 = a.num("--fall", 35.0);
    let side: Option<f32> = a.get("--side").and_then(|v| v.parse().ok());
    p.acts()[..n].fill(0);
    for h in hs {
        let mut pts = Vec::new();
        for &z in &zs {
            for &x in &xs {
                pts.push([x, h, z]);
            }
        }
        let dir = side.map(|d| [d.to_radians().sin() * fall, 0.0, d.to_radians().cos() * fall]).unwrap_or([0.0, -fall, 0.0]);
        let mut got: Vec<Option<[f32; 3]>> = Vec::new();
        for chunk in pts.chunks((4 << 20) / n) {
            let jobs: Vec<Job> = chunk
                .iter()
                .enumerate()
                .map(|(i, &pos)| {
                    p.set_pose(i, &BodyState { pos, quat_wxyz: [1.0, 0.0, 0.0, 0.0], vel: dir, ang_vel: [0.0; 3] });
                    Job { parent: NONE, out: NONE, from: from as u32, n: n as u32, acts: 0, trace: (i * n) as u32, pose: i as u32, ..Job::NEW }
                })
                .collect();
            let res = p.run(&jobs);
            for (i, r) in res.iter().enumerate() {
                let t = &p.trace()[i * n..i * n + r.ticks as usize];
                let mut hit = None;
                let mut v = dir;
                for s in t {
                    let d = [s.v[0] - v[0], s.v[1] - v[1], s.v[2] - v[2]];
                    let jump = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                    if s.flags & 15 != 0 || jump > 1.5 {
                        hit = Some(s.p);
                        break;
                    }
                    v = s.v;
                }
                got.push(hit);
            }
        }
        println!("from y {h}{}:", side.map(|d| format!(", shot towards {d}")).unwrap_or_default());
        print!("  z \\ x");
        for &x in &xs {
            print!("{x:5.0}");
        }
        println!();
        for (r, &z) in zs.iter().enumerate().rev() {
            print!("{z:7.0}");
            for (c, &x) in xs.iter().enumerate() {
                match got[r * xs.len() + c] {
                    Some(q) if side.is_none() => print!("{:5.0}", q[1]),
                    Some(q) => print!("{:5.0}", ((q[0] - x).powi(2) + (q[2] - z).powi(2)).sqrt()),
                    None => print!("    ."),
                }
            }
            println!();
        }
    }
}

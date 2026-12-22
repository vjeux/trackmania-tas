//! `tmbeam graft --tape G --a 370 --b 520 --spot x,y,z --yaw D [--h --vy --v
//! --pitch]`: two states of one run, the car put in the same pose in both, and
//! yet the reactor pushes differently. Which words of the car's block carry the
//! difference? Take them from A into B until the push is A's, then drop every
//! word that is not needed.

use crate::lab::quat;
use crate::search::axis;
use crate::{die, Args};
use forkoracle::inject::BodyState;
use forkoracle::inproc::*;

pub fn run(a: &Args) {
    let mut p = crate::pool(a, 8);
    let from = p.from;
    let tape = crate::phys::load(a.need("--tape"), from);
    let (ta, tb): (usize, usize) = (a.num("--a", 370), a.num("--b", 520));
    let n: usize = a.num("--ticks", 6);
    let top = ta.max(tb);
    p.acts()[..top].copy_from_slice(&tape[..top]);
    p.acts()[top..top + n].fill((a.num("--pedals", 1u32) << 8) | (a.num("--steer", 0i32) as i8 as u8 as u32));
    p.run(&[(ta, 1u32), (tb, 2)].map(|(t, s)| Job { out: s, from: from as u32, n: t as u32, ..Job::NEW }));
    let spot: Vec<f32> = a.need("--spot").split(',').map(|x| x.parse().unwrap_or_else(|_| die("--spot x,y,z"))).collect();
    let (yaw, v) = (a.num("--yaw", 0.0f32), a.num("--v", 80.0f32));
    let st = BodyState { pos: [spot[0], spot[1] + a.num("--h", 2.0f32), spot[2]], quat_wxyz: quat(yaw, a.num("--pitch", 10.0), 0.0), vel: [yaw.to_radians().sin() * v, a.num("--vy", -7.0f32), yaw.to_radians().cos() * v], ang_vel: [0.0; 3] };
    p.set_pose(0, &st);
    let at = |s: u32| from as u32 + if s == 1 { ta as u32 } else { tb as u32 };
    let turn = a.get("--by") == Some("turn");
    let push = |r: &Res| -> f32 {
        if turn {
            // how fast it turns about its own up axis, degrees a second
            let u = axis(&r.q, 1);
            return (r.w[0] * u[0] + r.w[1] * u[1] + r.w[2] * u[2]).to_degrees();
        }
        let dt = r.ticks as f32 * 0.01;
        let ac: [f32; 3] = std::array::from_fn(|i| (r.v[i] - st.vel[i]) / dt + if i == 1 { 25.0 } else { 0.0 });
        let f = axis(&st.quat_wxyz, 2);
        ac[0] * f[0] + ac[1] * f[1] + ac[2] * f[2]
    };
    // The block right after the pose is in, no tick run.
    p.run(&[1u32, 2].map(|s| Job { parent: s, from: at(s), pose: 0, dump: s, ..Job::NEW }));
    let (raw, ib) = (p.image(1), p.image(2));
    let shift = (tb as i64 - ta as i64) * 10;
    let clock = |w: u32, t: usize| (2200..2200 + 10 * t as i64 + 7000).contains(&(w as i64)) && w % 10 == 0;
    let ia: Vec<u32> = raw.iter().map(|&w| if clock(w, ta) { (w as i64 + shift) as u32 } else { w }).collect();
    let r = p.run(&[1u32, 2].map(|s| Job { parent: s, from: at(s), n: n as u32, acts: top as u32, pose: 0, ..Job::NEW }));
    let (pa, pb) = (push(&r[0]), push(&r[1]));
    println!("{}: {pa:.1} from tick {ta}, {pb:.1} from tick {tb}", if turn { "turn rate" } else { "push along the nose" });
    let diff: Vec<usize> = (0..ia.len()).filter(|&k| ia[k] != ib[k]).collect();
    let mut trial = |p: &mut Pool, sets: &[Vec<usize>]| -> Vec<f32> {
        let mut out = Vec::new();
        for c in sets.chunks(4000) {
            for (i, s) in c.iter().enumerate() {
                p.set_patch(10 + i, &s.iter().map(|&k| (k, ia[k])).collect::<Vec<_>>());
            }
            let jobs: Vec<Job> = (0..c.len()).map(|i| Job { parent: 2, from: at(2), n: n as u32, acts: top as u32, pose: 0, patch: 10 + i as u32, ..Job::NEW }).collect();
            out.extend(p.run(&jobs).iter().map(|r| if r.flags & OK != 0 { push(r) } else { f32::NAN }));
        }
        out
    };
    let all = trial(&mut p, &[diff.clone()])[0];
    println!("{} words differ; all of them taken from A: {all:.1}", diff.len());
    let show = |k: usize| {
        let g = |w: u32| { let f = f32::from_bits(w); if w == 0 { "0".into() } else if f.is_finite() && f.abs() > 1e-5 && f.abs() < 1e7 { format!("{f:.4}") } else { format!("i{}", w as i32) } };
        format!("+{:#06x}: {} in A, {} in B", 4 * k, g(ia[k]), g(ib[k]))
    };
    let one = trial(&mut p, &diff.iter().map(|&k| vec![k]).collect::<Vec<_>>());
    println!("one word at a time, those that move the push by more than 3 %% of the gap:");
    for (&k, x) in diff.iter().zip(&one) {
        if (x - pb).abs() > 0.03 * (pa - pb).abs() {
            println!("   {}  -> {x:.1}", show(k));
        }
    }
    if (all - pa).abs() > 0.1 * (pa - pb).abs() {
        println!("the block does not explain it");
        return;
    }
    let mut need = diff.clone();
    let mut size = need.len() / 2;
    while size > 0 {
        let cuts: Vec<Vec<usize>> = (0..need.len().div_ceil(size)).map(|c| need.iter().enumerate().filter(|(i, _)| i / size != c).map(|x| *x.1).collect()).collect();
        let r = trial(&mut p, &cuts);
        match r.iter().position(|x| (x - pa).abs() < 0.05 * (pa - pb).abs()) {
            Some(c) => need = cuts[c].clone(),
            None => size /= 2,
        }
        if need.is_empty() {
            break;
        }
        size = size.min(need.len());
    }
    println!("needed together ({} words):", need.len());
    for &k in &need {
        println!("   {}", show(k));
    }
}

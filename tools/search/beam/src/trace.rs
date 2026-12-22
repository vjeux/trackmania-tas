//! `tmbeam trace --tape G.Ghost.Gbx [--every N]`: a run, tick by tick, as the
//! engine has it.

use crate::search::{axis, speed};
use crate::Args;
use forkoracle::inproc::*;

pub fn run(a: &Args) {
    let mut p = crate::pool(a, 8);
    p.set_total(a.num("--total", 3));
    let from = p.from;
    let tape = crate::phys::load(a.need("--tape"), from);
    p.acts()[..tape.len()].copy_from_slice(&tape);
    let r = p.run(&[Job { parent: NONE, out: NONE, from: from as u32, n: tape.len() as u32, acts: 0, trace: 0, pose: NONE }])[0];
    let every: usize = a.num("--every", 25);
    println!("{} ticks, gates {}, finish tick {}", r.ticks, r.cps, r.finish as i32);
    println!("   t      x      y      z   km/h    vx    vy    vz | up             | forward        | wheels reactor gates | input");
    let mut last = 0;
    for t in 0..r.ticks as usize {
        let s = p.trace()[t];
        let k = s.flags & 0xfff;
        if (t + 1) % every != 0 && k & !31 == last & !31 && t + 1 != r.ticks as usize {
            continue;
        }
        last = k;
        let (u, f, i) = (axis(&s.q, 1), axis(&s.q, 2), tape[t]);
        println!(
            "{:5.2} {:6.1} {:6.1} {:6.1} {:5.0} {:6.1}{:6.1}{:6.1} | {:4.1} {:4.1} {:4.1} | {:4.1} {:4.1} {:4.1} | {:04b} g{} r{}{} {} | {}{} {:4}",
            (t + 1) as f32 / 100.0, s.p[0], s.p[1], s.p[2], speed(&s) * 3.6, s.v[0], s.v[1], s.v[2], u[0], u[1], u[2], f[0], f[1], f[2],
            s.flags & 15, s.flags >> 4 & 1, s.flags >> 8 & 3, s.flags >> 10 & 3, s.cps, if i >> 8 & 1 != 0 { "G" } else { "." }, if i >> 9 & 1 != 0 { "B" } else { "." }, i as u8 as i8
        );
    }
}

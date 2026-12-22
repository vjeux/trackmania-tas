//! `tmbeam bench --tape G --at T`: what a branch costs, split into the ticks and
//! the savestate, and how many bytes a state really differs in.

use crate::Args;
use forkoracle::inproc::*;

pub fn run(a: &Args) {
    let slots = 4000;
    let mut p = crate::pool(a, slots);
    let from = p.from;
    let tape = crate::phys::load(a.need("--tape"), from);
    let at: usize = a.num("--at", 900);
    p.acts()[..tape.len()].copy_from_slice(&tape);
    p.run(&[Job { parent: NONE, out: 0, from: from as u32, n: at as u32, acts: 0, trace: NONE, ..Job::NEW }]);
    // Warm every worker up on a mix of states, as a search does.
    let mix = |n: u32, out: bool, k: usize| -> Vec<Job> {
        (0..k).map(|i| Job { parent: 0, out: if out { 1 + (i % (slots - 1)) as u32 } else { NONE }, from: (from + at) as u32, n, acts: at as u32, trace: NONE, ..Job::NEW }).collect()
    };
    println!("state at tick {at}: {} lines of 64 bytes", p.lines(0));
    p.run(&mix(100, false, 4000));
    for (n, out) in [(0u32, false), (1, false), (10, false), (10, true), (50, false), (100, false)] {
        let k = if n > 10 { 8000 } else { 40000 };
        let j = mix(n, out, k);
        let t = std::time::Instant::now();
        p.run(&j);
        let us = t.elapsed().as_secs_f64() * 1e6 * p.workers() as f64 / k as f64;
        println!("{n:4} ticks{}: {us:7.1} us a job on one core, {:.0} jobs/s in all", if out { " and saved" } else { "" }, p.workers() as f64 * 1e6 / us);
    }
}

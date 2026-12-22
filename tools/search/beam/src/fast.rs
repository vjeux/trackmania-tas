//! `tmbeam fast`: are the in-process savestates EXACT, and what do they cost?

use crate::engine::{Act, Out};
use crate::{die, open, Args, Rng};
use forkoracle::inproc::*;

fn same(a: &Res, b: &Res) -> bool {
    let f = |r: &Res| -> Vec<u32> { r.q.iter().chain(&r.p).chain(&r.v).chain(&r.w).map(|x| x.to_bits()).chain([r.cps, r.finish, r.flags & 0xffff]).collect() };
    f(a) == f(b)
}

pub fn run(a: &Args) {
    let (e, _) = open(a);
    let mut p = crate::pool(a, a.num("--slots", 20000));
    p.set_total(a.num("--total", 3));
    let n: usize = a.num("--drives", 1200);
    let (steps, k) = (a.num("--steps", 100usize), 10usize);
    let mut rng = Rng::new(a.num("--seed", 3));
    let menu: Vec<Act> = [-127i8, -60, 0, 60, 127].iter().flat_map(|&s| [(true, false), (true, true), (false, false), (false, true)].map(|(g, b)| Act { steer: s, gas: g, brake: b })).collect();
    for (i, m) in menu.iter().enumerate() {
        for t in 0..k {
            p.acts()[i * k + t] = pack(m.steer, m.gas, m.brake);
        }
    }
    let base = menu.len() * k;
    let tapes: Vec<Vec<usize>> = (0..n).map(|_| (0..steps).map(|s| if s < 6 { 8 } else { rng.below(menu.len()) }).collect()).collect();
    // 1. Every drive as a chain of saved states.
    let t0 = std::time::Instant::now();
    let mut last = vec![Res::default(); n];
    for s in 0..steps {
        let jobs: Vec<Job> = (0..n)
            .map(|d| Job { parent: if s == 0 { NONE } else { (d + ((s - 1) % 2) * n) as u32 }, out: (d + (s % 2) * n) as u32, from: (p.from + s * k) as u32, n: k as u32, acts: (tapes[d][s] * k) as u32, trace: NONE, ..Job::NEW })
            .collect();
        last = p.run(&jobs);
    }
    let dt = t0.elapsed().as_secs_f64();
    println!("chained: {} steps of {k} ticks, every one restored and saved: {:.0}/s", n * steps, (n * steps) as f64 / dt);
    let bad = last.iter().filter(|r| r.flags & OK == 0).count();
    // 2. The same drives, each in ONE go from the start.
    for d in 0..n {
        for (s, &m) in tapes[d].iter().enumerate() {
            for t in 0..k {
                p.acts()[base + d * steps * k + s * k + t] = pack(menu[m].steer, menu[m].gas, menu[m].brake);
            }
        }
    }
    let t0 = std::time::Instant::now();
    let jobs: Vec<Job> = (0..n).map(|d| Job { parent: NONE, out: NONE, from: p.from as u32, n: (steps * k) as u32, acts: (base + d * steps * k) as u32, trace: NONE, ..Job::NEW }).collect();
    let whole = p.run(&jobs);
    println!("from the start in one go: {:.0} drives/s of {} ticks", n as f64 / t0.elapsed().as_secs_f64(), steps * k);
    let ok = (0..n).filter(|&d| same(&last[d], &whole[d])).count();
    println!("chain vs one go: {ok} of {n} bit-identical ({bad} not OK, {} worker deaths)", p.deaths());
    // 3. The fork engine, a different mechanism.
    let mut door = e.door(0).unwrap_or_else(die);
    let m = a.num("--fork-checks", 150usize).min(n);
    let mut agree = 0;
    for d in 0..m {
        let tape: Vec<Act> = tapes[d].iter().flat_map(|&m| [menu[m]; 10]).collect();
        match e.replay(&mut door, d % e.roots.len(), &tape) {
            Ok(Out::Live(l)) => {
                let bits = |q: &[f32]| q.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                let r = &last[d];
                agree += (bits(&l.st.q) == bits(&r.q) && bits(&l.st.p) == bits(&r.p) && bits(&l.st.v) == bits(&r.v) && bits(&l.st.w) == bits(&r.w) && l.st.cps == r.cps && l.st.rlvl as u32 == (r.flags >> 8) & 3) as usize;
            }
            Ok(Out::Ended(t, _)) => agree += (t.is_some() == (last[d].finish != u32::MAX)) as usize,
            Err(x) => println!("{x}"),
        }
    }
    println!("savestates vs the fork engine: {agree} of {m} bit-identical");
    // 4. What a beam step costs: random states, one macro, nothing kept.
    for (label, keep) in [("not saved", false), ("saved", true)] {
        let jobs: Vec<Job> = (0..200_000usize)
            .map(|i| Job { parent: (rng.below(n) + ((steps - 1) % 2) * n) as u32, out: if keep { (2 * n + i % (p.slots - 2 * n)) as u32 } else { NONE }, from: (p.from + steps * k) as u32, n: k as u32, acts: (rng.below(menu.len()) * k) as u32, trace: NONE, ..Job::NEW })
            .collect();
        let t0 = std::time::Instant::now();
        let r = p.run(&jobs);
        println!("a macro of {k} ticks from a random state, {label}: {:.0}/s ({} OK)", jobs.len() as f64 / t0.elapsed().as_secs_f64(), r.iter().filter(|r| r.flags & OK != 0).count());
    }
}

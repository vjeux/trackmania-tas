//! `tmbeam climb --tape G [--tape H ..] --goal F --out DIR --minutes M`: restart
//! the beam from the middle of our best runs, polish what it finds, keep what
//! is better.
//!
//! A run fresh from the beam is worth half a second less than the same run
//! polished, so a restart may finish LATER than its parent by `--slack` of the
//! time it redoes. Judging it before the polish would throw every new idea away.

use crate::goal::Goal;
use crate::polish::{line, measure, polish, slots, Opt, Run};
use crate::search::{beam, certify, Cfg};
use crate::{die, Args, Rng};
use std::path::Path;

pub fn run(a: &Args) {
    let g = Goal::load(a.need("--goal")).unwrap_or_else(die);
    let width: usize = a.num("--width", 6000);
    let seed: u64 = a.num("--seed", 1);
    let o = Opt { batch: a.num("--batch", 6000), keep: 10, span: 120, begin: 0, secs: a.num("--polish", 40.0), say: false };
    let mut p = crate::pool(a, (2 * width + 1).max(slots(&o)));
    let from = p.from;
    let mut elite: Vec<Run> = Vec::new();
    for t in a.all("--tape") {
        match measure(&mut p, &g, crate::phys::load(t, from)) {
            Some(r) => elite.push(r),
            None => println!("{t} does not finish here"),
        }
    }
    if elite.is_empty() {
        die::<()>("no run to climb from");
    }
    elite.sort_by(|a, b| a.score.total_cmp(&b.score));
    let room: usize = a.num("--elite", 8);
    let (after, slack): (usize, f32) = (a.num("--after", 0), a.num("--slack", 0.05));
    let menu: [&[(f32, f32)]; 6] = [&[(130.0, 200.0)], &[(75.0, 170.0), (130.0, 200.0)], &[(200.0, 220.0)], &[(60.0, 180.0)], &[(100.0, 200.0), (250.0, 250.0)], &[(40.0, 150.0), (130.0, 200.0)]];
    let mut rng = Rng::new(seed);
    let joins: [&[f32]; 4] = [&[60.0], &[100.0], &[50.0, 150.0], &[80.0, 200.0]];
    let out = Path::new(a.need("--out"));
    let clock = std::time::Instant::now();
    let limit = a.num("--minutes", 60.0f32) * 60.0;
    let (mut n, mut files, mut sure) = (0usize, 0usize, elite[0].score);
    println!("from {:.2} ticks, {} runs", elite[0].score, elite.len());
    while clock.elapsed().as_secs_f32() < limit {
        n += 1;
        let i = rng.below(elite.len()).min(rng.below(elite.len()));
        let par = elite[i].clone();
        let hi = (par.score as usize).saturating_sub(40).max(after + 1);
        let t = after + rng.below(hi - after);
        // Ahead of whom: the parent, and the best run there is.
        let mut lines = vec![std::sync::Arc::new(line(&mut p, &g, &par))];
        if i > 0 {
            lines.push(std::sync::Arc::new(line(&mut p, &g, &elite[0])));
        }
        let c = Cfg {
            width,
            branch: 12 + rng.below(8),
            ticks: [6, 8, 10, 12][rng.below(4)],
            cell: [5.0, 7.0, 9.0, 12.0][rng.below(4)],
            cap: 1 + rng.below(3),
            limit: (par.score + slack * (par.score - t as f32) + 2.0) / 100.0,
            seed: rng.next() >> 12,
            extra: 236,
            only: 0,
            grace: 1 + rng.below(3),
            closed: rng.below(4) > 0,
            etas: menu[rng.below(menu.len())].to_vec(),
            prefix: par.tape[..t].to_vec(),
            quiet: true,
            lines,
            joins: joins[rng.below(4)].to_vec(),
            put: Vec::new(),
            more: Vec::new(),
            until: 0,
            tail: 0,
            value: a.get("--value").map(|f| std::sync::Arc::new(crate::value::Net::load(f))),
            share: a.num("--share", 4),
            record: None,
        };
        let f = beam(&mut p, &g, &c);
        let head = format!("{:5.0} s #{n} parent {:.1} from {t}, {} ticks a step, cell {}, push {:?}, join {:?}:", clock.elapsed().as_secs_f32(), par.score, c.ticks, c.cell, c.etas.iter().map(|e| e.0).collect::<Vec<_>>(), c.joins);
        if f.is_empty() {
            println!("{head} nothing in time");
            continue;
        }
        let found = f.len();
        let mut pool: Vec<Run> = Vec::new();
        for x in f.into_iter().take(400) {
            if pool.len() >= o.keep {
                break;
            }
            if let Some(r) = measure(&mut p, &g, x.tape) {
                if pool.iter().all(|q| (q.score - r.score).abs() > 1e-4) {
                    pool.push(r);
                }
            }
        }
        if pool.is_empty() {
            println!("{head} {found} finishes that do not repeat");
            continue;
        }
        let raw = pool.iter().map(|r| r.score).fold(f32::INFINITY, f32::min);
        polish(&mut p, &g, &mut pool, &Opt { begin: t.saturating_sub(100).max(after), ..o }, &mut rng);
        let got = pool.swap_remove(0);
        println!("{head} {found} finish, best {raw:.1}, polished {:.1}{}", got.score, if got.score < elite[0].score { "  <== BEST" } else if got.score < par.score { "  better" } else { "" });
        // A child takes its parent's place, so the elite stays a set of
        // different runs; a worse one only fills an empty place.
        if elite.iter().all(|e| (e.score - got.score).abs() > 1e-4) {
            if got.score < par.score {
                elite[i] = got;
            } else if elite.len() < room {
                elite.push(got);
            } else if got.score < elite.last().unwrap().score {
                *elite.last_mut().unwrap() = got;
            }
        }
        elite.sort_by(|a, b| a.score.total_cmp(&b.score));
        if elite[0].score < sure - 0.5 {
            sure = elite[0].score;
            certify(a, &[elite[0].tape.clone()], from, out, &format!("c{seed}-{files:03}"));
            files += 1;
        }
    }
    println!("{n} restarts; {}", elite.iter().map(|e| format!("{:.1}", e.score)).collect::<Vec<_>>().join(" "));
    drop(p);
    let tapes: Vec<Vec<u32>> = elite.into_iter().map(|r| r.tape).collect();
    certify(a, &tapes, from, out, &format!("e{seed}"));
}

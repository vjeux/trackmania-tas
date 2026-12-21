//! `tmbeam pages`: how much memory one engine state really is, measured by
//! comparing a paused state's writable memory with the root it was forked from.

use crate::engine::{Act, Out};
use crate::{die, open, Args, Rng};
use forkoracle::procmem::{maps, Mem};

pub fn run(a: &Args) {
    let (e, _) = open(a);
    let mut door = e.door(0).unwrap_or_else(die);
    let root = e.root_pid(0);
    let regions: Vec<(u64, u64, String)> = maps(root)
        .into_iter()
        .filter(|r| r.perms.starts_with("rw") && !r.path.contains("forkshim") && !r.path.starts_with("/dev"))
        .map(|r| (r.start, r.end, r.path.clone()))
        .collect();
    let total: u64 = regions.iter().map(|r| r.1 - r.0).sum();
    println!("{} writable regions, {:.0} MB", regions.len(), total as f64 / 1e6);
    let mut rng = Rng::new(7);
    let mut tape: Vec<Act> = Vec::new();
    while tape.len() < 1510 {
        let act = Act { steer: [-127, 0, 0, 127][rng.below(4)], gas: rng.below(5) > 0, brake: rng.below(8) == 0 };
        tape.extend([act; 10]);
    }
    let image = |pid: i32| -> Vec<Vec<u8>> {
        let mut m = Mem::open(pid).unwrap_or_else(|| die("cannot open memory"));
        regions.iter().map(|r| m.read(r.0, (r.1 - r.0) as usize).unwrap_or_default()).collect()
    };
    let base = image(root);
    let mut union = std::collections::BTreeSet::new();
    let mut prev: Option<Vec<Vec<u8>>> = None;
    for t in [1usize, 10, 100, 110, 500, 510, 1000, 1010, 1500, 1510] {
        let Ok(Out::Live(l)) = e.replay(&mut door, 0, &tape[..t]) else { println!("{t}: ended"); continue };
        let now = image(l.node.pid);
        let same_maps = maps(l.node.pid).iter().filter(|r| r.perms.starts_with("rw")).map(|r| r.end - r.start).sum::<u64>() == maps(root).iter().filter(|r| r.perms.starts_with("rw")).map(|r| r.end - r.start).sum::<u64>();
        let count = |x: &[Vec<u8>], y: &[Vec<u8>], mut u: Option<&mut std::collections::BTreeSet<u64>>| {
            let (mut pg, mut ln) = (0usize, 0usize);
            for (k, (p, q)) in x.iter().zip(y).enumerate() {
                if p.len() != q.len() {
                    println!("   region {:#x} {} unreadable in one of them", regions[k].0, regions[k].2);
                    continue;
                }
                for (i, (c, d)) in p.chunks(4096).zip(q.chunks(4096)).enumerate() {
                    if c != d {
                        pg += 1;
                        ln += c.chunks(64).zip(d.chunks(64)).filter(|(a, b)| a != b).count();
                        if let Some(u) = u.as_deref_mut() {
                            u.insert(regions[k].0 + 4096 * i as u64);
                        }
                    }
                }
            }
            (pg, ln)
        };
        let (pg, ln) = count(&base, &now, Some(&mut union));
        let step = prev.as_ref().map(|p| count(p, &now, None));
        println!("tick {t:4}: {pg:4} pages, {ln:5} lines ({:.0} KB) differ from the root; since the row above: {step:?}; same maps {same_maps}; union {} pages", ln as f64 / 16.0, union.len());
        prev = Some(now);
    }
    let flag = Mem::open(root).and_then(|mut m| m.read(forkoracle::car::module_base(root).unwrap() + 0x1abd860, 4));
    println!("frame-budget override flag during the race: {flag:?}");
}

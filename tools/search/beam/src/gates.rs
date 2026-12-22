//! `tmbeam gates --tape FINISHING.Ghost.Gbx --ticks a,b,c,d`: which words of the
//! engine count the gates, found by behaviour. The ticks straddle the gates:
//! one before the first, then one after each.

use crate::engine::{Act, Out};
use crate::{die, open, Args};
use forkoracle::procmem::{maps, Mem};

pub fn run(a: &Args) {
    let (e, _) = open(a);
    let mut door = e.door(0).unwrap_or_else(die);
    let tape: Vec<Act> = crate::phys::load(a.need("--tape"), e.from())
        .iter()
        .map(|&x| Act { steer: x as u8 as i8, gas: x >> 8 & 1 != 0, brake: x >> 9 & 1 != 0 })
        .collect();
    let ticks: Vec<usize> = a.need("--ticks").split(',').map(|x| x.parse().unwrap_or_else(|_| die("--ticks a,b,c"))).collect();
    let mut images: Vec<Vec<(u64, Vec<u8>)>> = Vec::new();
    for &t in &ticks {
        match e.replay(&mut door, 0, &tape[..t]) {
            Ok(Out::Live(l)) => {
                println!("tick {t}: at {:?}, counter as read today: {}", l.st.p, l.st.cps);
                let mut m = Mem::open(l.node.pid).unwrap_or_else(|| die("cannot open memory"));
                images.push(
                    maps(l.node.pid)
                        .into_iter()
                        .filter(|r| r.perms.starts_with("rw") && !r.path.contains("forkshim") && !r.path.starts_with("/dev"))
                        .filter_map(|r| m.read(r.start, (r.end - r.start) as usize).map(|b| (r.start, b)))
                        .collect(),
                );
            }
            Ok(Out::Ended(t2, c)) => return println!("tick {t}: the engine ended the run ({t2:?}, {c:?})"),
            Err(x) => return println!("tick {t}: {x}"),
        }
    }
    let part = e.participant(0);
    let word = |img: &Vec<(u64, Vec<u8>)>, at: u64| -> Option<u32> {
        let (s, b) = img.iter().find(|(s, b)| at >= *s && at + 4 <= *s + b.len() as u64)?;
        let o = (at - s) as usize;
        Some(u32::from_le_bytes(b[o..o + 4].try_into().unwrap()))
    };
    let mut n = 0;
    let mut found: Vec<u64> = Vec::new();
    for (s, b) in &images[0] {
        for o in (0..b.len() - 3).step_by(4) {
            let first = u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
            if first > 8 {
                continue;
            }
            let at = s + o as u64;
            if (1..images.len()).all(|i| word(&images[i], at) == Some(first + i as u32)) {
                n += 1;
                found.push(at);
                if n <= 40 {
                    println!("  {at:#x} counts {first}..{}  participant{:+#x}", first + images.len() as u32 - 1, at as i64 - part as i64);
                }
            }
        }
    }
    println!("{n} words count the gates");
    // Who points at them: the engine's own objects, one hop, then two.
    let pid = e.root_pid(0);
    let mut m = Mem::open(pid).unwrap_or_else(|| die("cannot open memory"));
    let c = e.car(0);
    let roots = [("participant", c.participant, 0x1200usize), ("playground", c.playground, 0x2000), ("sim", c.sim, 0x400), ("controller", c.controller, 0x2000), ("scene", c.scene, 0x800), ("phy", c.phy, 0x2000)];
    let ptrs = |m: &mut Mem, at: u64, len: usize| -> Vec<(usize, u64)> {
        m.read(at, len).map(|b| b.chunks_exact(8).enumerate().map(|(i, x)| (8 * i, u64::from_le_bytes(x.try_into().unwrap()))).filter(|x| x.1 > 0x10000 && x.1 < 1 << 47 && x.1 % 8 == 0).collect()).unwrap_or_default()
    };
    for (name, at, len) in roots {
        for (o, p) in ptrs(&mut m, at, len) {
            for f in &found {
                if *f >= p && *f - p < 0x1000 {
                    println!("  {f:#x} = [{name}+{o:#x}] + {:#x}", f - p);
                }
            }
            for (o2, p2) in ptrs(&mut m, p, 0x800) {
                for f in &found {
                    if *f >= p2 && *f - p2 < 0x400 {
                        println!("  {f:#x} = [[{name}+{o:#x}]+{o2:#x}] + {:#x}", f - p2);
                    }
                }
            }
        }
    }
}

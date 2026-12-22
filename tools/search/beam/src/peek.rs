//! `tmbeam peek --tape G --a 300,320,340 --b 350,370 [--len 0x2200]`: the words
//! of the car's physics block that are one value in every `--a` state and
//! another in every `--b` state, or that move between them. For finding the
//! variable behind a behaviour that differs between two states.
//!
//! `--watch 0x1c,0x20 --ticks a:b:step`: those words as floats and ints over time.

use crate::engine::{Act, Out};
use crate::{die, open, Args};
use forkoracle::procmem::Mem;

fn list(s: &str) -> Vec<usize> {
    s.split(',').map(|x| x.parse().unwrap_or_else(|_| die("ticks a,b,c"))).collect()
}

pub fn run(a: &Args) {
    let (e, _) = open(a);
    let mut door = e.door(0).unwrap_or_else(die);
    let tape: Vec<Act> = crate::phys::load(a.need("--tape"), e.from()).iter().map(|&x| Act { steer: x as u8 as i8, gas: x >> 8 & 1 != 0, brake: x >> 9 & 1 != 0 }).collect();
    let c = e.car(0).clone();
    let len = a.get("--len").map(|s| usize::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|_| die("--len 0x.."))).unwrap_or(0x2200);
    let mut dump = |t: usize| -> Vec<u8> {
        let Ok(Out::Live(l)) = e.replay(&mut door, 0, &tape[..t]) else { die(format!("tick {t}: no state")) };
        Mem::open(l.node.pid).and_then(|mut m| m.read(c.phy, len)).unwrap_or_else(|| die("cannot read the car"))
    };
    let word = |b: &Vec<u8>, o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let show = |w: u32| {
        let f = f32::from_bits(w);
        if w == 0 { "0".to_string() } else if f.is_finite() && f.abs() > 1e-5 && f.abs() < 1e7 { format!("{f:.4}") } else { format!("i{}", w as i32) }
    };
    if let Some(w) = a.get("--watch") {
        let off: Vec<usize> = w.split(',').map(|x| usize::from_str_radix(x.trim_start_matches("0x"), 16).unwrap_or_else(|_| die("--watch 0x.."))).collect();
        let r: Vec<usize> = a.need("--ticks").split(':').map(|x| x.parse().unwrap_or_else(|_| die("--ticks a:b:step"))).collect();
        println!("tick {}", off.iter().map(|o| format!("{:>11}", format!("+{o:#x}"))).collect::<String>());
        for t in (r[0]..=r[1]).step_by(r[2]) {
            let b = dump(t);
            println!("{t:4} {}", off.iter().map(|&o| format!("{:>11}", show(word(&b, o)))).collect::<String>());
        }
        return;
    }
    let (ta, tb) = (list(a.need("--a")), list(a.need("--b")));
    let (da, db): (Vec<_>, Vec<_>) = (ta.iter().map(|&t| dump(t)).collect(), tb.iter().map(|&t| dump(t)).collect());
    for o in (0..len).step_by(4) {
        let (x, y): (Vec<u32>, Vec<u32>) = (da.iter().map(|b| word(b, o)).collect(), db.iter().map(|b| word(b, o)).collect());
        let same = |v: &Vec<u32>| v.iter().all(|w| *w == v[0]);
        let apart = x.iter().all(|w| !y.contains(w));
        let kind = if same(&x) && same(&y) && x[0] != y[0] { "switch" } else if same(&x) && apart { "wakes " } else if same(&y) && apart { "rests " } else { continue };
        println!("{kind} +{o:#06x}: {}  ->  {}", x.iter().map(|&w| show(w)).collect::<Vec<_>>().join(" "), y.iter().map(|&w| show(w)).collect::<Vec<_>>().join(" "));
    }
}

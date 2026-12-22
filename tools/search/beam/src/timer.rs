//! `tmbeam timer --tape G --ticks before,just-after,later,later2`: where the
//! engine keeps the time a reactor was switched on, or the time it has left.

use crate::engine::{Act, Out};
use crate::{die, open, Args};
use forkoracle::procmem::Mem;

pub fn run(a: &Args) {
    let (e, _) = open(a);
    let mut door = e.door(0).unwrap_or_else(die);
    let tape: Vec<Act> = crate::phys::load(a.need("--tape"), e.from()).iter().map(|&x| Act { steer: x as u8 as i8, gas: x >> 8 & 1 != 0, brake: x >> 9 & 1 != 0 }).collect();
    let ticks: Vec<usize> = a.need("--ticks").split(',').map(|x| x.parse().unwrap_or_else(|_| die("--ticks a,b,c,d"))).collect();
    let c = e.car(0).clone();
    let len = 0x2200;
    let mut img: Vec<Vec<u8>> = Vec::new();
    for &t in &ticks {
        let Ok(Out::Live(l)) = e.replay(&mut door, 0, &tape[..t]) else { return println!("tick {t}: no state") };
        println!("tick {t}: reactor {}{} at {:?}", l.st.rlvl, l.st.rtype, l.st.p);
        img.push(Mem::open(l.node.pid).and_then(|mut m| m.read(c.phy, len)).unwrap_or_else(|| die("cannot read the car")));
    }
    let w = |i: usize, o: usize| u32::from_le_bytes(img[i][o..o + 4].try_into().unwrap());
    let f = |i: usize, o: usize| f32::from_bits(w(i, o));
    for o in (0..len).step_by(4) {
        let dt = |i: usize| (ticks[i] as f32 - ticks[1] as f32) * 0.01;
        let n = ticks.len();
        // a clock time written once: the same after the gate, different before
        if (2..n).all(|i| w(i, o) == w(1, o)) && w(0, o) != w(1, o) && (2000..60000).contains(&w(1, o)) {
            println!("  car+{o:#x}: {} -> {} and stays (race {:.2} s)", w(0, o), w(1, o), (w(1, o) as f32 - 2200.0) / 1000.0);
        }
        // seconds left or gone, as a float; or ms as an integer
        if (2..n).all(|i| ((f(i, o) - f(1, o)).abs() - dt(i)).abs() < 0.02) && f(1, o).is_finite() {
            println!("  car+{o:#x}: float {:.3} -> {:.3} .. {:.3}, moves with the clock", f(0, o), f(1, o), f(n - 1, o));
        }
        if (2..n).all(|i| ((w(i, o) as i64 - w(1, o) as i64).abs() - (dt(i) * 1000.0) as i64).abs() < 15) && w(1, o) < 100_000 {
            println!("  car+{o:#x}: int {} -> {} .. {}, moves with the clock", w(0, o), w(1, o), w(n - 1, o));
        }
    }
}

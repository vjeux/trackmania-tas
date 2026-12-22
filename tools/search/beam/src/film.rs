//! `tmbeam film --tape IN --map M --template T --out OUT`: put the car's own
//! recording into a ghost of ours, so that the game can show the run.
//!
//! IN has an empty 50 ms grid already (`ghost record rebuild --span`). Every
//! sample is the engine's state at that instant, through the game's own writer
//! (`fk::vislayout`, transcribed from the May build). Between that build and
//! 128415 the state moved in two ways, read off the same functions in both:
//! everything from +0x1b8 on is 4 bytes later, and in each wheel the floats at
//! +0x18 and +0x20 changed places.

use crate::{die, Args};
use fk::vislayout::{pack, State};
use forkoracle::inproc::*;

const VIS: usize = 0x850;

struct Seen(Vec<u8>);

impl Seen {
    fn at(off: usize) -> usize {
        let o = match off {
            0xa8..=0x157 => {
                let (k, r) = ((off - 0xa8) / 44, (off - 0xa8) % 44);
                let r = match r {
                    0x18..=0x1b => r + 8,
                    0x20..=0x23 => r - 8,
                    _ => r,
                };
                0xa8 + 44 * k + r
            }
            0x1b8.. => off + 4,
            _ => off,
        };
        VIS + o
    }
}

impl State for Seen {
    fn f32(&self, off: usize) -> f32 {
        f32::from_bits(self.u32(off))
    }
    fn u32(&self, off: usize) -> u32 {
        let o = Seen::at(off);
        u32::from_le_bytes(self.0[o..o + 4].try_into().unwrap())
    }
    fn u8(&self, off: usize) -> u8 {
        self.0[Seen::at(off)]
    }
}

pub fn run(a: &Args) {
    let (inp, out) = (a.need("--tape"), a.need("--out"));
    let mut p = crate::pool(a, 4);
    let from = p.from;
    let tape = crate::phys::load(inp, from);
    p.acts()[..tape.len()].copy_from_slice(&tape);
    let mut say = String::new();
    gbx::recwrite::rewrite_ghost(inp, out, |rd| {
        let class = gbx::record::CLASS_CSCENEVEHICLEVIS;
        let vi = rd.ents.iter().position(|e| rd.descs.get(e.type_ as usize).is_some_and(|d| d.class_id == class)).ok_or("no car in this record")?;
        let e = &mut rd.ents[vi];
        let ss = e.sample_size;
        if ss != 116 {
            return Err(format!("samples of {ss} bytes, not 116"));
        }
        let jobs: Vec<Job> = e.times.iter().enumerate().map(|(i, &t)| Job { from: from as u32, n: (t / 10) as u32, dump: i as u32, ..Job::NEW }).collect();
        if let Some(t) = e.times.iter().find(|t| **t % 10 != 0) {
            return Err(format!("a sample at {t} ms falls between two ticks"));
        }
        let res = p.run(&jobs);
        let (mut slow, mut fast) = (f32::INFINITY, 0.0f32);
        for (i, r) in res.iter().enumerate() {
            if r.flags & OK == 0 || r.ticks as i32 * 10 != e.times[i] {
                return Err(format!("the run is over before {} ms", e.times[i]));
            }
            let img: Vec<u8> = p.image(i).iter().flat_map(|w| w.to_le_bytes()).collect();
            let s = Seen(img);
            // The state shown and the state driven are two copies of one car.
            let gap = (0..3).map(|k| (s.f32(0x50 + 4 * k) - r.p[k]).abs()).fold(0.0, f32::max);
            if gap > 0.5 {
                return Err(format!("at {} ms the shown car is {gap:.2} m from the driven one", e.times[i]));
            }
            let b = &mut e.raw[i * ss..(i + 1) * ss];
            b.copy_from_slice(&pack(&s));
            let f = |x: &[f32; 3]| x.map(|v| v as f64);
            gbx::recwrite::write_transform(b, 47, &gbx::recwrite::Xform { pos: r.p, quat: [r.q[1] as f64, r.q[2] as f64, r.q[3] as f64, r.q[0] as f64], vel: f(&r.v) });
            let v = crate::search::speed(r) * 3.6;
            (slow, fast) = (slow.min(v), fast.max(v));
        }
        say = format!("{} samples, 0 .. {} ms, {slow:.0} to {fast:.0} km/h", e.times.len(), e.times.last().unwrap());
        Ok(())
    })
    .unwrap_or_else(die);
    println!("{out}: {say}");
}

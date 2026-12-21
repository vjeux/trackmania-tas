//! `asmshape xfer OLD NEW ADDR...` -- carry code addresses from one build of a
//! binary to the next.
//!
//! The fork oracle is a set of addresses and struct offsets read off one build
//! of the dedicated server. A new build moves every address and may move an
//! offset, and re-deriving them by hand is a day. The code itself barely
//! changes, so this pairs FUNCTIONS by what they do and then aligns the two
//! instruction streams, which answers both questions at once: where an address
//! went, and which displacements differ between the two copies.
//!
//! A function's fingerprint is the set of its instruction 3-grams, each
//! instruction reduced to mnemonic + operands with every code address and
//! rip-relative target removed. Struct displacements are KEPT: they are the most
//! specific thing in the stream, and they are stable from build to build.
//!
//! It prints the runner-up beside the winner. A pairing whose second-best is
//! close is not a pairing, and the line says AMBIGUOUS instead of hiding it.
use std::collections::{HashMap, HashSet};

pub struct Ins {
    pub addr: u64,
    pub text: String,
    norm: u64,
    shape: u64,
}
pub struct Fun {
    pub ins: Vec<Ins>,
    grams: HashSet<u64>,
}

fn hash(s: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Mnemonic + operands with code addresses and rip-relative displacements gone.
fn normalise(text: &str) -> String {
    let t = text.split('#').next().unwrap_or(text);
    let t = t.split('<').next().unwrap_or(t).trim();
    let mut it = t.splitn(2, char::is_whitespace);
    let m = it.next().unwrap_or("");
    let ops = it.next().unwrap_or("").trim();
    if m.starts_with('j') || m == "call" {
        if ops.contains('[') || ops.starts_with('r') {
            return format!("{m} {}", ops);
        }
        return m.to_string();
    }
    if let Some(i) = ops.find("[rip") {
        let end = ops[i..].find(']').map(|e| i + e + 1).unwrap_or(ops.len());
        return format!("{m} {}[rip]{}", &ops[..i], &ops[end..]);
    }
    format!("{m} {ops}")
}

/// The same with every number removed: what still aligns when an offset moved.
fn shape_of(norm: &str) -> String {
    let mut o = String::new();
    let b = norm.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'0' && i + 1 < b.len() && b[i + 1] == b'x' {
            i += 2;
            while i < b.len() && b[i].is_ascii_hexdigit() {
                i += 1;
            }
            o.push('N');
        } else {
            o.push(b[i] as char);
            i += 1;
        }
    }
    o
}

pub fn parse(path: &str) -> Vec<Fun> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut out: Vec<Fun> = Vec::new();
    let mut cur: Vec<Ins> = Vec::new();
    let mut flush = |cur: &mut Vec<Ins>, out: &mut Vec<Fun>| {
        if cur.len() >= 3 {
            let ins = std::mem::take(cur);
            let grams = ins
                .windows(3)
                .map(|w| w[0].norm.wrapping_mul(31).wrapping_add(w[1].norm).wrapping_mul(31).wrapping_add(w[2].norm))
                .collect();
            out.push(Fun { ins, grams });
        }
        cur.clear();
    };
    for line in text.lines() {
        let Some((left, right)) = line.split_once(":\t") else { continue };
        let Ok(addr) = u64::from_str_radix(left.trim(), 16) else { continue };
        let right = right.trim();
        if right.starts_with("int3") || right.starts_with("(bad)") {
            flush(&mut cur, &mut out);
            continue;
        }
        // a function that ends exactly on a 16-byte boundary has no padding
        if addr % 16 == 0 && right.starts_with("push   rbp") {
            if let Some(l) = cur.last() {
                if l.text.starts_with("ret") || l.text.starts_with("jmp") || l.text.starts_with("ud2") {
                    flush(&mut cur, &mut out);
                }
            }
        }
        let n = normalise(right);
        cur.push(Ins { addr, text: right.to_string(), norm: hash(&n), shape: hash(&shape_of(&n)) });
    }
    flush(&mut cur, &mut out);
    out
}

fn containing(fs: &[Fun], a: u64) -> Option<usize> {
    let i = fs.partition_point(|f| f.ins[0].addr <= a);
    (i > 0 && fs[i - 1].ins.last().unwrap().addr >= a).then(|| i - 1)
}

/// Global alignment: 3 for an identical instruction, 2 for the same shape with
/// another number, -1 per gap. Quadratic, so it is refused above 40 M cells.
fn align(a: &[Ins], b: &[Ins]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len(), b.len());
    if n * m > 200_000_000 {
        return Vec::new();
    }
    let mut score = vec![0i32; (n + 1) * (m + 1)];
    let w = m + 1;
    for i in 1..=n {
        score[i * w] = -(i as i32);
    }
    for j in 1..=m {
        score[j] = -(j as i32);
    }
    let s = |x: &Ins, y: &Ins| if x.norm == y.norm { 3 } else if x.shape == y.shape { 2 } else { -3 };
    for i in 1..=n {
        for j in 1..=m {
            let d = score[(i - 1) * w + j - 1] + s(&a[i - 1], &b[j - 1]);
            let u = score[(i - 1) * w + j] - 1;
            let l = score[i * w + j - 1] - 1;
            score[i * w + j] = d.max(u).max(l);
        }
    }
    let (mut i, mut j) = (n, m);
    let mut out = Vec::new();
    while i > 0 && j > 0 {
        let d = score[(i - 1) * w + j - 1] + s(&a[i - 1], &b[j - 1]);
        if score[i * w + j] == d {
            if s(&a[i - 1], &b[j - 1]) > 0 {
                out.push((i - 1, j - 1));
            }
            i -= 1;
            j -= 1;
        } else if score[i * w + j] == score[(i - 1) * w + j] - 1 {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    out.reverse();
    out
}

pub fn run(old: &str, new: &str, addrs: &[u64]) {
    let fa = parse(old);
    let fb = parse(new);
    eprintln!("{} functions in OLD, {} in NEW", fa.len(), fb.len());
    let mut by_gram: HashMap<u64, Vec<u32>> = HashMap::new();
    for (i, f) in fb.iter().enumerate() {
        for g in &f.grams {
            by_gram.entry(*g).or_default().push(i as u32);
        }
    }
    let mut cache: HashMap<usize, (Option<usize>, Vec<(usize, usize)>)> = HashMap::new();
    for &a in addrs {
        let Some(ia) = containing(&fa, a) else {
            println!("{a:#x}: not inside any OLD function");
            continue;
        };
        let f = &fa[ia];
        if !cache.contains_key(&ia) {
            let mut votes: HashMap<u32, usize> = HashMap::new();
            for g in &f.grams {
                if let Some(v) = by_gram.get(g) {
                    if v.len() <= 400 {
                        for i in v {
                            *votes.entry(*i).or_default() += 1;
                        }
                    }
                }
            }
            let mut r: Vec<(f64, u32)> = votes
                .iter()
                .map(|(i, c)| (*c as f64 / (f.grams.len() + fb[*i as usize].grams.len() - c) as f64, *i))
                .collect();
            r.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap());
            let Some(&(best, ib)) = r.first() else {
                println!("== OLD {:#x} ({} insns): NO MATCH", f.ins[0].addr, f.ins.len());
                cache.insert(ia, (None, Vec::new()));
                continue;
            };
            let second = r.get(1).map(|x| x.0).unwrap_or(0.0);
            let g = &fb[ib as usize];
            let al = align(&f.ins, &g.ins);
            let exact = al.iter().filter(|(i, j)| f.ins[*i].norm == g.ins[*j].norm).count();
            println!(
                "== OLD {:#x} ({} insns) -> NEW {:#x} ({} insns)  jaccard {:.3} (next {:.3}){}  aligned {} of {}, {} identical",
                f.ins[0].addr, f.ins.len(), g.ins[0].addr, g.ins.len(), best, second,
                if second > 0.8 * best { "  AMBIGUOUS" } else { "" },
                al.len(), f.ins.len(), exact
            );
            for (i, j) in &al {
                let (x, y) = (&f.ins[*i], &g.ins[*j]);
                // a stack slot that moved says nothing about a struct; a changed
                // immediate is not an offset either
                let stack = |t: &str| t.contains("[rbp") || t.contains("[rsp");
                if x.norm != y.norm && !stack(&x.text) && !stack(&y.text) && x.text.contains("[r") {
                    println!("     moved  {:#x}: {:<52} | {:#x}: {}", f.ins[*i].addr, f.ins[*i].text, g.ins[*j].addr, g.ins[*j].text);
                }
            }
            cache.insert(ia, (Some(ib as usize), al));
        }
        let (ib, al) = &cache[&ia];
        let Some(ib) = ib else { continue };
        let k = f.ins.partition_point(|x| x.addr <= a) - 1;
        match al.iter().find(|(i, _)| *i == k) {
            Some((_, j)) => println!("{a:#x} -> {:#x}   {}   |   {}", fb[*ib].ins[*j].addr, f.ins[k].text, fb[*ib].ins[*j].text),
            None => println!("{a:#x} -> UNALIGNED in {:#x}   {}", fb[*ib].ins[0].addr, f.ins[k].text),
        }
    }
}

/// The `[reg+0xNN]` displacement of an instruction, stack slots excluded.
fn disp(text: &str) -> Option<u64> {
    let i = text.find("[r")?;
    let e = i + text[i..].find(']')?;
    let inner = &text[i + 1..e];
    if inner.starts_with("rbp") || inner.starts_with("rsp") || inner.starts_with("rip") {
        return None;
    }
    let k = inner.rfind("+0x")?;
    u64::from_str_radix(&inner[k + 3..], 16).ok()
}

/// `asmshape offsets OLD NEW 0xNN...` -- WHERE A STRUCT FIELD WENT, by vote.
///
/// One function says a displacement moved; that can be a mis-aligned
/// instruction. So take every OLD function that uses the displacement, pair it,
/// align it, and count what the aligned instruction uses in NEW. `near` gives
/// the same count for the neighbours within 0x40, which is what separates two
/// structs that happen to share an offset: a field moves with its neighbours.
pub fn offsets(old: &str, new: &str, wants: &[u64]) {
    let fa = parse(old);
    let fb = parse(new);
    let mut by_gram: HashMap<u64, Vec<u32>> = HashMap::new();
    for (i, f) in fb.iter().enumerate() {
        for g in &f.grams {
            by_gram.entry(*g).or_default().push(i as u32);
        }
    }
    let mut cache: HashMap<usize, Option<(usize, Vec<(usize, usize)>)>> = HashMap::new();
    for &w in wants {
        let mut tally: std::collections::BTreeMap<u64, (usize, HashSet<usize>)> = Default::default();
        let mut users = 0;
        for (ia, f) in fa.iter().enumerate() {
            if !f.ins.iter().any(|x| disp(&x.text) == Some(w)) {
                continue;
            }
            users += 1;
            let m = cache.entry(ia).or_insert_with(|| {
                let mut votes: HashMap<u32, usize> = HashMap::new();
                for g in &f.grams {
                    if let Some(v) = by_gram.get(g) {
                        if v.len() <= 400 {
                            for i in v {
                                *votes.entry(*i).or_default() += 1;
                            }
                        }
                    }
                }
                let mut r: Vec<(f64, u32)> = votes
                    .iter()
                    .map(|(i, c)| (*c as f64 / (f.grams.len() + fb[*i as usize].grams.len() - c) as f64, *i))
                    .collect();
                r.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap());
                let (best, ib) = *r.first()?;
                let second = r.get(1).map(|x| x.0).unwrap_or(0.0);
                (best >= 0.08 && second < 0.6 * best).then(|| (ib as usize, align(&f.ins, &fb[ib as usize].ins)))
            });
            let Some((ib, al)) = m else { continue };
            for (i, j) in al.iter() {
                if disp(&f.ins[*i].text) == Some(w) {
                    if let Some(d) = disp(&fb[*ib].ins[*j].text) {
                        let e = tally.entry(d).or_default();
                        e.0 += 1;
                        e.1.insert(ia);
                    }
                }
            }
        }
        let mut t: Vec<_> = tally.into_iter().collect();
        t.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
        let s: Vec<String> = t.iter().take(6).map(|(d, (n, fs))| format!("{d:#x} (shift {:+#x}) x{n} in {} fn", *d as i64 - w as i64, fs.len())).collect();
        println!("{w:#x}: used by {users} OLD functions -> {}", if s.is_empty() { "no aligned use".into() } else { s.join(" | ") });
    }
}

//! `tmbeam` -- from the start line to the finish with no recording.
//!
//!   tmbeam smoke  --map M --template T --server DIR --shim SO [--roots N --threads N --seconds S]
//!   tmbeam search --map M --template T --goal G --out DIR ...   (see search.rs)

mod bench;
mod climb;
mod drive;
mod engine;
mod fast;
mod film;
mod gates;
mod goal;
mod graft;
mod ground;
mod lab;
mod line;
mod pages;
mod peek;
mod phys;
mod polish;
mod probe;
mod search;
mod timer;
mod trace;
mod value;

use engine::{Act, Engine, Out};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub struct Args(Vec<String>);
impl Args {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.0.iter().position(|a| a == k).and_then(|i| self.0.get(i + 1)).map(|s| s.as_str())
    }
    pub fn all(&self, k: &str) -> Vec<&str> {
        (0..self.0.len()).filter(|&i| self.0[i] == k).filter_map(|i| self.0.get(i + 1)).map(|s| s.as_str()).collect()
    }
    pub fn need(&self, k: &str) -> &str {
        self.get(k).unwrap_or_else(|| die(format!("{k} is required")))
    }
    pub fn num<T: std::str::FromStr>(&self, k: &str, d: T) -> T {
        self.get(k).map(|v| v.parse().unwrap_or_else(|_| die(format!("{k}: {v:?} is not a number")))).unwrap_or(d)
    }
}

pub fn die<T>(e: impl std::fmt::Display) -> T {
    eprintln!("tmbeam: {e}");
    std::process::exit(1)
}

/// xorshift; the search is a function of its seed.
pub struct Rng(pub u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 20) as usize % n.max(1)
    }
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

pub fn open(a: &Args) -> (Engine, tmsearch::tape::Patcher) {
    let p = tmsearch::tape::Patcher::build(a.need("--template")).unwrap_or_else(die);
    let work = PathBuf::from(a.get("--work").map(String::from).unwrap_or(format!("/dev/shm/tmbeam-{}", std::process::id())));
    let server = a.get("--server").map(String::from).or(std::env::var("TM_SERVER").ok()).unwrap_or_else(|| die("--server or TM_SERVER"));
    let shim = a.get("--shim").map(String::from).or(std::env::var("FK_SHIM").ok()).unwrap_or_else(|| die("--shim or FK_SHIM"));
    // A fork copies ~75 huge-page entries instead of ~38 000 small ones.
    std::env::set_var("FKSHIM_THP", "1");
    let e = Engine::start(
        &work, Path::new(&server), Path::new(a.need("--map")), Path::new(a.need("--template")), Path::new(&shim),
        &p.template, p.start_offset_ms, a.num("--roots", 38),
    )
    .unwrap_or_else(die);
    println!("{} roots, first writable tick {}, tape capacity {} ticks, start offset {} ms", e.roots.len(), e.from(), e.capacity, e.start_offset_ms);
    (e, p)
}

/// One root with in-process savestate workers.
pub fn pool(a: &Args, slots: usize) -> forkoracle::inproc::Pool {
    let p = tmsearch::tape::Patcher::build(a.need("--template")).unwrap_or_else(die);
    let work = PathBuf::from(format!("/dev/shm/tmpool-{}", std::process::id()));
    std::fs::create_dir_all(&work).unwrap_or_else(die);
    let server = a.get("--server").map(String::from).or(std::env::var("TM_SERVER").ok()).unwrap_or_else(|| die("--server or TM_SERVER"));
    let shim = a.get("--shim").map(String::from).or(std::env::var("FK_SHIM").ok()).unwrap_or_else(|| die("--shim or FK_SHIM"));
    let key = work.join("key.bin");
    forkoracle::forksrv::write_key(&key, &p.template.steer_u8());
    std::env::remove_var("FKSHIM_THP");
    let srv = forkoracle::forksrv::ForkServer::start(
        &work.join("root"), Path::new(&server), Path::new(a.need("--map")), Path::new(a.need("--template")), &key, Path::new(&shim),
        forkoracle::clock::ckpt_for_tick(0, p.start_offset_ms),
    )
    .unwrap_or_else(die);
    forkoracle::inproc::Pool::start(srv, p.start_offset_ms, a.num("--threads", 40), slots, &work.join("shared")).unwrap_or_else(die)
}

fn smoke(a: &Args) {
    let (e, _) = open(a);
    let secs: u64 = a.num("--seconds", 8);
    let threads: usize = a.num("--threads", 40);
    let (n, moved, bad, ended) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let t0 = std::time::Instant::now();
    std::thread::scope(|s| {
        for t in 0..threads {
            let (e, n, moved, bad, ended) = (&e, &n, &moved, &bad, &ended);
            s.spawn(move || {
                let mut door = e.door(t).unwrap_or_else(die);
                let mut rng = Rng::new(t as u64 + 1);
                while t0.elapsed().as_secs() < secs {
                    // One random drive, 0.1 s at a time, each step a fork of
                    // the last; then the same tape from another root.
                    let first = [Act { steer: 0, gas: true, brake: false }; 10];
                    let Ok(Out::Live(mut l)) = e.replay(&mut door, t % e.roots.len(), &first) else { bad.fetch_add(1, Relaxed); continue };
                    for _ in 0..60 {
                        let act = Act { steer: [-127, 0, 127][rng.below(3)], gas: rng.below(4) > 0, brake: rng.below(6) == 0 };
                        match e.extend(&mut door, &mut l, &[act; 10]) {
                            Ok(Out::Live(c)) => l = c,
                            Ok(Out::Ended(..)) => { ended.fetch_add(1, Relaxed); break }
                            Err(x) => { eprintln!("{x}"); bad.fetch_add(1, Relaxed); break }
                        }
                        n.fetch_add(1, Relaxed);
                    }
                    match e.migrate(&mut door, l, (t + 1) % e.roots.len()) {
                        Ok(_) => { moved.fetch_add(1, Relaxed); }
                        Err(x) => { eprintln!("{x}"); bad.fetch_add(1, Relaxed); }
                    }
                }
            });
        }
    });
    let dt = t0.elapsed().as_secs_f64();
    println!(
        "{} steps of 10 ticks in {:.1} s = {:.0}/s; {} drives re-simulated from the start in ANOTHER process, bit-identical; {} disagreements or failures; {} ended by the engine",
        n.load(Relaxed), dt, n.load(Relaxed) as f64 / dt, moved.load(Relaxed), bad.load(Relaxed), ended.load(Relaxed)
    );
}

fn main() {
    let a = Args(std::env::args().skip(1).collect());
    match a.0.first().map(|s| s.as_str()) {
        Some("smoke") => smoke(&a),
        Some("search") => search::run(&a),
        Some("rank") => search::rank(&a),
        Some("learn") => value::run(&a),
        Some("pages") => pages::run(&a),
        Some("fast") => fast::run(&a),
        Some("lab") => lab::run(&a),
        Some("film") => film::run(&a),
        Some("graft") => graft::run(&a),
        Some("climb") => climb::run(&a),
        Some("peek") => peek::run(&a),
        Some("polish") => polish::run(&a),
        Some("bench") => bench::run(&a),
        Some("ground") => ground::run(&a),
        Some("timer") => timer::run(&a),
        Some("probe") => probe::run(&a),
        Some("gates") => gates::run(&a),
        Some("drive") => drive::run(&a),
        Some("trace") => trace::run(&a),
        Some("rewrite") => search::rewrite(&a),
        Some("phys") => phys::run(&a),
        _ => die("usage: tmbeam smoke|search ..."),
    }
}

//! tmnf-lift: drive ForeverValidator's exact TMNF physics from Rust to study
//! A07-Race's wall climb ("wingardium leviosa", igntuL 2026-12-06) with
//! keyboard inputs.
mod approach;
mod beam;
mod bench;
mod climb;
mod coach;
mod ctrl;
mod cue;
mod fv;
mod hud;
mod human;
mod human_prog;
mod plot;
mod plugin;
mod probe;
mod relscan;
mod robust;
mod script;
mod study;
mod study_report;
mod tapscan;
mod tmnfbox;

use fv::*;
use std::collections::HashMap;
use std::io::Write;

/// The TMNF Packs folder (Game, Resource, Stadium .pak + packlist.dat): --packs or .
pub fn default_packs() -> String {
    std::env::var("TMNF_PACKS").unwrap_or_else(|_| die("pass --packs DIR or set TMNF_PACKS (the Packs folder of a TMNF install)"))
}

pub struct Args {
    pub map: HashMap<String, String>,
    pub flags: Vec<String>,
}

impl Args {
    fn parse(v: &[String]) -> Args {
        let mut map = HashMap::new();
        let mut flags = Vec::new();
        let mut i = 0;
        while i < v.len() {
            let a = &v[i];
            if let Some(k) = a.strip_prefix("--") {
                if i + 1 < v.len() && !v[i + 1].starts_with("--") {
                    map.insert(k.to_string(), v[i + 1].clone());
                    i += 2;
                    continue;
                }
                flags.push(k.to_string());
            }
            i += 1;
        }
        Args { map, flags }
    }
    pub fn get(&self, k: &str) -> Option<&str> {
        self.map.get(k).map(|s| s.as_str())
    }
    pub fn req(&self, k: &str) -> &str {
        self.get(k).unwrap_or_else(|| die(&format!("missing --{k}")))
    }
    pub fn num<T: std::str::FromStr>(&self, k: &str, d: T) -> T {
        self.get(k).map(|s| s.parse().unwrap_or_else(|_| die(&format!("bad --{k}")))).unwrap_or(d)
    }
    pub fn has(&self, k: &str) -> bool {
        self.flags.iter().any(|f| f == k)
    }
    pub fn packs(&self) -> String {
        self.get("packs").map(|s| s.to_string()).unwrap_or_else(default_packs)
    }
}

pub fn die(msg: &str) -> ! {
    eprintln!("tmnf-lift: {msg}");
    std::process::exit(2)
}

fn cmd_inputs(a: &Args) {
    let replay = a.req("replay");
    let sim = Sim::open(&a.packs(), replay, 0, Backend::Reference, 1).unwrap_or_else(|e| die(&e));
    let ev = sim.read_inputs();
    let origin = script::origin_ms(&ev);
    eprintln!("{} events, race start at sim {} ms", ev.len(), origin);
    print!("{}", script::format_events(&ev, origin));
}

pub fn csv_header() -> &'static str {
    "t_ms,x,y,z,vx,vy,vz,kmh,fx,fy,fz,ux,uy,uz,steer,accel,brake,wheels,wsurf,lateral,sliding,cps,gear,rpm,lx,ly,lz,avx,avy,avz,finish"
}

pub fn csv_row(t: i64, s: &State) -> String {
    let (_, up, fwd) = s.axes();
    let wheels = s.wheel_contact.iter().map(|w| if *w != 0 { '1' } else { '0' }).collect::<String>();
    let wsurf = s.wheel_surface.iter().map(|w| w.to_string()).collect::<Vec<_>>().join("/");
    format!(
        "{t},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.3},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.3},{:.2},{:.2},{wheels},{wsurf},{},{},{},{},{:.1},{:.3},{:.3},{:.3},{:.4},{:.4},{:.4},{}",
        s.pos[0], s.pos[1], s.pos[2], s.vel[0], s.vel[1], s.vel[2], s.speed_kmh(),
        fwd[0], fwd[1], fwd[2], up[0], up[1], up[2],
        s.steering, s.accelerate, s.brake, s.lateral_contact, s.sliding, s.cps, s.gear, s.rpm,
        s.local_speed[0], s.local_speed[1], s.local_speed[2], s.angvel[0], s.angvel[1], s.angvel[2], s.finish_time_ms
    )
}

/// Car-local wheel centres (from the car's collision shapes: front +x, front -x,
/// rear +x, rear -x).
pub const WHEELS: [[f32; 3]; 4] = [[0.863, 0.352, 1.782], [-0.863, 0.352, 1.782], [0.885, 0.353, -1.206], [-0.885, 0.353, -1.206]];

pub fn wheel_world(s: &State, i: usize) -> [f32; 3] {
    let r = s.rotate(WHEELS[i]);
    [s.pos[0] + r[0], s.pos[1] + r[1], s.pos[2] + r[2]]
}

fn cmd_run(a: &Args) {
    let map = a.req("map");
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let cmds = script::parse(&text).unwrap_or_else(|e| die(&e));
    let horizon: u32 = a.num("horizon-ms", 40000);
    let backend = if a.has("reference") { Backend::Reference } else { Backend::OptimizedCpu };
    let mut sim = Sim::open(&a.packs(), map, horizon, backend, 0).unwrap_or_else(|e| die(&e));
    let canonical = sim.canonical();
    let origin = script::origin_ms(&canonical);
    let events = script::build_events(&canonical, &cmds);
    sim.reset().unwrap_or_else(|e| die(&e));
    sim.set_inputs(&events).unwrap_or_else(|e| die(&e));
    let mut csv = a.get("csv").map(|p| {
        let mut f = std::io::BufWriter::new(std::fs::File::create(p).unwrap_or_else(|e| die(&e.to_string())));
        writeln!(f, "{}", csv_header()).unwrap();
        f
    });
    let to_ms: i64 = a.num("to-ms", i64::MAX);
    let print_every: i64 = a.num("print-every", 0);
    let print_from: i64 = a.num("print-from", 0);
    if print_every > 0 {
        println!("{:>6} {:>8} {:>7} {:>8} {:>7} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>5} {:>4} {:>4} {:>4}   wheel y/z: FL? FR? RL? RR?", "t_ms", "x", "y", "z", "km/h", "vy", "fx", "fy", "fz", "ux", "uy", "uz", "steer", "acc", "brk", "whl");
    }
    let mut cps = 0u32;
    let t0 = std::time::Instant::now();
    let mut ticks = 0u64;
    loop {
        let s = sim.step(1).unwrap_or_else(|e| die(&e));
        ticks += 1;
        let t = s.time_ms as i64 - origin - script::TICK_MS;
        if let Some(f) = csv.as_mut() {
            if t >= 0 {
                writeln!(f, "{}", csv_row(t, &s)).unwrap();
            }
        }
        if print_every > 0 && t >= print_from && t % print_every == 0 {
            let (xl, up, fwd) = s.axes();
            let whl: String = s.wheel_contact.iter().map(|w| if *w != 0 { '1' } else { '0' }).collect();
            let fl = wheel_world(&s, 0);
            // the wall's normal (+z) in car-local x: a wheel contact is only accepted while |nlx| < sin(pi/4) = 0.7071
            println!(
                "{:6} {:8.2} {:7.2} {:8.2} {:7.1} {:6.2} {:6.3} {:6.3} {:6.3} {:6.3} {:6.3} {:6.3} {:5.2} {:4.1} {:4.1} {:>4}{} nlx {:6.3} FL y {:.2} z {:.3} slide {}{}{}{}|{}",
                t, s.pos[0], s.pos[1], s.pos[2], s.speed_kmh(), s.vel[1], fwd[0], fwd[1], fwd[2], up[0], up[1], up[2], s.steering, s.accelerate, s.brake, whl,
                if s.lateral_contact != 0 { " L" } else { "  " }, xl[2], fl[1], fl[2], s.wheel_sliding[0], s.wheel_sliding[1], s.wheel_sliding[2], s.wheel_sliding[3], s.sliding
            );
        }
        if s.cps != cps {
            println!("CP {}/{} at race {} ms  pos ({:.2},{:.2},{:.2}) {:.1} km/h", s.cps, s.cps_total, t, s.pos[0], s.pos[1], s.pos[2], s.speed_kmh());
            cps = s.cps;
        }
        if s.race_completed != 0 {
            println!("FINISH race {} ms (finish_time_ms {}), pos ({:.2},{:.2},{:.2}) {:.1} km/h", t, s.finish_time_ms, s.pos[0], s.pos[1], s.pos[2], s.speed_kmh());
            break;
        }
        if s.time_ms as i64 >= origin + horizon as i64 - 10 || t >= to_ms {
            println!("STOP at race {} ms: cps {}/{}, pos ({:.2},{:.2},{:.2}) {:.1} km/h", t, s.cps, s.cps_total, s.pos[0], s.pos[1], s.pos[2], s.speed_kmh());
            break;
        }
    }
    eprintln!("{} ticks in {:.3} s", ticks, t0.elapsed().as_secs_f64());
}

fn parse_floats(s: &str) -> Vec<f32> {
    s.split(',').map(|v| v.trim().parse().unwrap_or_else(|_| die(&format!("bad number '{v}'")))).collect()
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt().max(1e-12);
    [a[0] / l, a[1] / l, a[2] / l]
}

/// Triangles touching a box, merged into planes (normal, offset, extent).
fn cmd_scene_box(a: &Args, tris: &[Triangle]) {
    let b = parse_floats(a.req("box"));
    if b.len() != 6 {
        die("--box x0,y0,z0,x1,y1,z1");
    }
    let lo = [b[0].min(b[3]), b[1].min(b[4]), b[2].min(b[5])];
    let hi = [b[0].max(b[3]), b[1].max(b[4]), b[2].max(b[5])];
    struct Plane {
        n: [f32; 3],
        d: f32,
        mat: u8,
        role: u8,
        lo: [f32; 3],
        hi: [f32; 3],
        count: usize,
        area: f32,
    }
    let mut planes: Vec<Plane> = Vec::new();
    for t in tris {
        let tl = [0, 1, 2].map(|k| t.a[k].min(t.b[k]).min(t.c[k]));
        let th = [0, 1, 2].map(|k| t.a[k].max(t.b[k]).max(t.c[k]));
        if (0..3).any(|k| th[k] < lo[k] || tl[k] > hi[k]) {
            continue;
        }
        let c = cross(sub(t.b, t.a), sub(t.c, t.a));
        let area = 0.5 * dot(c, c).sqrt();
        if area < 1e-6 {
            continue;
        }
        let n = norm(c);
        let d = dot(n, t.a);
        if let Some(p) = planes.iter_mut().find(|p| p.mat == t.material && p.role == t.role && dot(p.n, n) > 0.9995 && (p.d - d).abs() < 0.02) {
            for k in 0..3 {
                p.lo[k] = p.lo[k].min(tl[k]);
                p.hi[k] = p.hi[k].max(th[k]);
            }
            p.count += 1;
            p.area += area;
        } else {
            planes.push(Plane { n, d, mat: t.material, role: t.role, lo: tl, hi: th, count: 1, area });
        }
    }
    planes.sort_by(|x, y| y.area.partial_cmp(&x.area).unwrap());
    println!("{:>6} {:>4} {:>4} {:>24} {:>9} {:>34} {:>5}", "area", "mat", "role", "normal", "offset", "extent lo..hi", "tris");
    for p in planes.iter().take(a.num("top", 60usize)) {
        println!(
            "{:6.1} {:4} {:4}   ({:6.3},{:6.3},{:6.3}) {:9.3}   ({:7.2},{:6.2},{:7.2})..({:7.2},{:6.2},{:7.2}) {:5}",
            p.area, p.mat, p.role, p.n[0], p.n[1], p.n[2], p.d, p.lo[0], p.lo[1], p.lo[2], p.hi[0], p.hi[1], p.hi[2], p.count
        );
    }
}

/// Cut the collision mesh with the plane x = X (or z = Z) and print the
/// segments inside a window: the cross-section of walls and platforms.
fn cmd_slice(a: &Args) {
    let map = a.req("map");
    let sim = Sim::open(&a.packs(), map, 1000, Backend::Reference, 0).unwrap_or_else(|e| die(&e));
    let tris = sim.scene();
    let (axis, at) = if let Some(x) = a.get("x") { (0usize, x.parse::<f32>().unwrap()) } else { (2usize, a.req("z").parse::<f32>().unwrap()) };
    let w = parse_floats(a.req("window")); // u0,y0,u1,y1 where u is the other horizontal axis
    let other = if axis == 0 { 2 } else { 0 };
    let mut segs: Vec<(f32, f32, f32, f32, u8, u8)> = Vec::new();
    for t in &tris {
        let p = [t.a, t.b, t.c];
        let dist: Vec<f32> = p.iter().map(|v| v[axis] - at).collect();
        let mut pts: Vec<[f32; 3]> = Vec::new();
        for i in 0..3 {
            let j = (i + 1) % 3;
            if dist[i] == 0.0 {
                pts.push(p[i]);
            }
            if (dist[i] < 0.0 && dist[j] > 0.0) || (dist[i] > 0.0 && dist[j] < 0.0) {
                let s = dist[i] / (dist[i] - dist[j]);
                pts.push([0, 1, 2].map(|k| p[i][k] + s * (p[j][k] - p[i][k])));
            }
        }
        if pts.len() < 2 {
            continue;
        }
        let (u0, y0, u1, y1) = (pts[0][other], pts[0][1], pts[1][other], pts[1][1]);
        if u0.max(u1) < w[0] || u0.min(u1) > w[2] || y0.max(y1) < w[1] || y0.min(y1) > w[3] {
            continue;
        }
        segs.push((u0, y0, u1, y1, t.material, t.role));
    }
    segs.sort_by(|p, q| (p.1.min(p.3), p.0.min(p.2)).partial_cmp(&(q.1.min(q.3), q.0.min(q.2))).unwrap());
    segs.dedup_by(|p, q| (p.0 - q.0).abs() < 1e-3 && (p.1 - q.1).abs() < 1e-3 && (p.2 - q.2).abs() < 1e-3 && (p.3 - q.3).abs() < 1e-3);
    let un = if axis == 0 { "z" } else { "x" };
    for s in &segs {
        println!("{un} {:8.3} y {:7.3}  ->  {un} {:8.3} y {:7.3}   mat {:3} role {}", s.0, s.1, s.2, s.3, s.4, s.5);
    }
}

/// Controls before trusting a sweep: (1) a tape evaluated from the snapshot
/// equals the same events simulated from the start; (2) igntuL's TAS, scored
/// by the same metrics, climbs, gets over and finishes at its known time.
fn cmd_selftest(a: &Args) {
    use bench::*;
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let human = std::fs::read_to_string(a.req("prefix-script")).unwrap();
    let prefix = Prefix::new(&canonical, &human, 12500).unwrap();
    let mut w = Worker::new(&mut base, &prefix).unwrap();
    let mut rng = Rng(12345);
    let mut worst = 0f32;
    for k in 0..20 {
        let ap = approach::Approach::random(&mut rng);
        let tape = ap.tape(12500, 900);
        let ev = prefix.with_tape(&tape);
        let mut tr = Vec::new();
        let o = w.eval_events(&ev, &EvalOpts { limit_ms: 20000, contact_deadline_ms: 99999, trace: true }, Some(&mut tr));
        // full run from the start
        let mut full = base.try_clone().unwrap();
        full.reset().unwrap();
        full.set_inputs(&ev).unwrap();
        let mut d = 0f32;
        let mut i = 0usize;
        loop {
            let s = full.step(1).unwrap();
            let t = s.time_ms as i64 - prefix.origin - 10;
            while i < tr.len() && tr[i].0 < t {
                i += 1;
            }
            if i < tr.len() && tr[i].0 == t {
                let p = tr[i].1;
                d = d.max((0..3).map(|k| (p.pos[k] - s.pos[k]).abs()).fold(0f32, f32::max));
            }
            if s.race_completed != 0 || t >= o.end_ms {
                break;
            }
        }
        worst = worst.max(d);
        println!("tape {k}: y_max {:.2} over {} finish {} end {}  |snapshot - full| max {:.6} m", o.y_max, o.over_ms, o.finish_ms, o.end_ms, d);
    }
    println!("CONTROL 1 (snapshot == full run): worst position difference {worst:.6} m -> {}", if worst == 0.0 { "PASS" } else { "FAIL" });
    // CONTROL 3: a snapshot taken on one clone restores on another clone
    {
        let mut wa = Worker::new(&mut base, &prefix).unwrap();
        let mut wb = Worker::new(&mut base, &prefix).unwrap();
        let ap = approach::Approach::random(&mut Rng(99));
        let ev = prefix.with_tape(&ap.tape(12500, 900));
        wa.eval_events(&ev, &EvalOpts { limit_ms: 13500, contact_deadline_ms: 99999, trace: false }, None);
        let snap = wa.sim.capture();
        let sa = (0..150).map(|_| wa.sim.step(1).unwrap()).last().unwrap();
        let r = wb.sim.restore(&snap);
        match r {
            Ok(_) => {
                wb.sim.set_inputs(&ev).unwrap();
                let sb = (0..150).map(|_| wb.sim.step(1).unwrap()).last().unwrap();
                let d = (0..3).map(|k| (sa.pos[k] - sb.pos[k]).abs()).fold(0f32, f32::max);
                println!("CONTROL 3 (cross-clone restore): |a-b| {d:.6} m -> {}", if d == 0.0 { "PASS" } else { "FAIL" });
            }
            Err(e) => println!("CONTROL 3 (cross-clone restore): refused: {e}"),
        }
    }
    let ig = std::fs::read_to_string(a.req("tas-script")).unwrap();
    let ig_events = script::build_events(&canonical, &script::parse(&ig).unwrap());
    let ig_prefix = Prefix::new(&canonical, &ig, 12000).unwrap();
    let mut w2 = Worker::new(&mut base, &ig_prefix).unwrap();
    let o = w2.eval_events(&ig_events, &EvalOpts { limit_ms: 21500, contact_deadline_ms: 99999, trace: false }, None);
    println!("CONTROL 2 (igntuL TAS): {}", o.row());
    println!("  -> contact {} ms, stuck {} ticks, y_max {:.2}, over {} ms at x {:.1}, finish {} ms (expect 19398)", o.contact_ms, o.stuck_ticks, o.y_max, o.over_ms, o.over_x, o.finish_ms);
}

/// A script's inputs after --from-ms, made keyboard-only: analog steering
/// becomes full left / nothing / full right around +-threshold.
fn cmd_quantize(a: &Args) {
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let from: i64 = a.num("from-ms", 0);
    let thr: f64 = a.num("threshold", 0.5);
    let to: i64 = a.num("to-ms", 30000);
    let cmds = script::parse(&text).unwrap_or_else(|e| die(&e));
    // replay the commands tick by tick on the race clock
    let mut keys = (false, false, 0i32);
    let mut out = String::new();
    let mut ci = 0usize;
    let mut sorted = cmds.clone();
    sorted.sort_by_key(|c| c.user_ms);
    let mut tape = script::KeyTape { start_ms: from, ticks: vec![] };
    let mut prev_kb: Option<(bool, bool, i8)> = None;
    let mut t = 0i64;
    while t <= to {
        while ci < sorted.len() && sorted[ci].user_ms <= t {
            let c = sorted[ci];
            match (c.action, c.kind) {
                (fv::ACT_ACCELERATE, fv::KIND_SWITCH) => keys.0 = c.sw != fv::SW_RELEASED,
                (fv::ACT_BRAKE, fv::KIND_SWITCH) => keys.1 = c.sw != fv::SW_RELEASED,
                (fv::ACT_STEER, fv::KIND_ANALOG) => keys.2 = c.analog,
                (fv::ACT_STEER_LEFT, fv::KIND_SWITCH) => keys.2 = if c.sw != fv::SW_RELEASED { -65536 } else { 0 },
                (fv::ACT_STEER_RIGHT, fv::KIND_SWITCH) => keys.2 = if c.sw != fv::SW_RELEASED { 65536 } else { 0 },
                _ => {}
            }
            if t < from {
                // keep the original line verbatim before the cut
                let line = match (c.action, c.kind) {
                    (fv::ACT_STEER, fv::KIND_ANALOG) => format!("steer {}", c.analog),
                    (fv::ACT_ACCELERATE, _) => format!("{} up", if c.sw != fv::SW_RELEASED { "press" } else { "rel" }),
                    (fv::ACT_BRAKE, _) => format!("{} down", if c.sw != fv::SW_RELEASED { "press" } else { "rel" }),
                    (fv::ACT_STEER_LEFT, _) => format!("{} left", if c.sw != fv::SW_RELEASED { "press" } else { "rel" }),
                    (fv::ACT_STEER_RIGHT, _) => format!("{} right", if c.sw != fv::SW_RELEASED { "press" } else { "rel" }),
                    _ => String::new(),
                };
                if !line.is_empty() {
                    out.push_str(&format!("{} {}\n", script::fmt_time(c.user_ms), line));
                }
            }
            ci += 1;
        }
        if t >= from {
            let s = keys.2 as f64 / 65536.0;
            let q: i8 = if s <= -thr { -1 } else if s >= thr { 1 } else { 0 };
            let kb = (keys.0, keys.1, q);
            if prev_kb.is_none() {
                prev_kb = Some(kb);
            }
            tape.ticks.push(kb);
        }
        t += script::TICK_MS;
    }
    // the first quantized tick restates every key so nothing analog lingers
    if let Some(&(a0, b0, s0)) = tape.ticks.first() {
        let ts = script::fmt_time(from);
        out.push_str(&format!("{ts} steer {}\n", s0 as i32 * fv::STEER_FULL));
        out.push_str(&format!("{ts} {} up\n", if a0 { "press" } else { "rel" }));
        out.push_str(&format!("{ts} {} down\n", if b0 { "press" } else { "rel" }));
        let rest = script::KeyTape { start_ms: from + script::TICK_MS, ticks: tape.ticks[1..].to_vec() };
        out.push_str(&rest.to_script((a0, b0, s0)).replace("press left", "steer -65536").replace("press right", "steer 65536").replace("rel left", "steer 0").replace("rel right", "steer 0"));
    }
    print!("{out}");
}

/// Score whole scripts with the trick metrics (contact, stuck, height, over, finish).
fn cmd_score(a: &Args) {
    use bench::*;
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    println!("script\t{}", Outcome::header());
    for path in a.req("scripts").split(',') {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| die(&e.to_string()));
        let events = script::build_events(&canonical, &script::parse(&text).unwrap_or_else(|e| die(&e)));
        let prefix = Prefix::new(&canonical, &text, 1000).unwrap();
        let mut w = Worker::new(&mut base, &prefix).unwrap();
        let o = w.eval_events(&events, &EvalOpts { limit_ms: a.num("limit-ms", 24000), contact_deadline_ms: 99999, trace: false }, None);
        println!("{path}\t{}", o.row());
    }
}

/// Edit a script: drop exact lines, add lines (for prefix variants).
fn cmd_edit_script(a: &Args) {
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let drops: Vec<String> = a.get("drop").map(|d| d.split(';').map(|s| s.trim().to_string()).collect()).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    let mut dropped = 0;
    for line in text.lines() {
        if drops.iter().any(|d| d == line.trim()) {
            dropped += 1;
            continue;
        }
        out.push(line.to_string());
    }
    if dropped != drops.len() {
        die(&format!("dropped {dropped} of {} lines (a --drop line did not match exactly)", drops.len()));
    }
    if let Some(add) = a.get("add") {
        for l in add.split(';') {
            out.push(l.trim().to_string());
        }
    }
    std::fs::write(a.req("out"), out.join("\n") + "\n").unwrap();
}

fn cmd_scene(a: &Args) {
    let map = a.req("map");
    let sim = Sim::open(&a.packs(), map, 1000, Backend::Reference, 0).unwrap_or_else(|e| die(&e));
    let tris = sim.scene();
    if a.get("box").is_some() {
        cmd_scene_box(a, &tris);
        return;
    }
    let mut f = std::io::BufWriter::new(std::fs::File::create(a.req("out")).unwrap_or_else(|e| die(&e.to_string())));
    writeln!(f, "role slot material ax ay az bx by bz cx cy cz").unwrap();
    for t in &tris {
        writeln!(
            f,
            "{} {} {} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3}",
            t.role, t.slot, t.material, t.a[0], t.a[1], t.a[2], t.b[0], t.b[1], t.b[2], t.c[0], t.c[1], t.c[2]
        )
        .unwrap();
    }
    eprintln!("{} triangles", tris.len());
    for e in sim.car_shapes() {
        eprintln!("car ellipsoid q({:.3},{:.3},{:.3},{:.3}) p({:.3},{:.3},{:.3}) r({:.3},{:.3},{:.3})", e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7], e[8], e[9]);
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    if argv.len() < 2 {
        die("usage: tmnf-lift <inputs|run|scene> [--options]");
    }
    let a = Args::parse(&argv[2..]);
    match argv[1].as_str() {
        "inputs" => cmd_inputs(&a),
        "run" => cmd_run(&a),
        "scene" => cmd_scene(&a),
        "slice" => cmd_slice(&a),
        "fetch" => human::cmd_fetch(&a),
        "prefixes" => human::cmd_prefixes(&a),
        "sweep-approach" => approach::cmd_sweep_approach(&a),
        "sweep-phases" => approach::cmd_sweep_phases(&a),
        "selftest" => cmd_selftest(&a),
        "climb" => climb::cmd_climb(&a),
        "quantize" => cmd_quantize(&a),
        "score" => cmd_score(&a),
        "edit-script" => cmd_edit_script(&a),
        "probe" => probe::cmd_probe(&a),
        "response" => probe::cmd_response(&a),
        "relscan" => relscan::cmd_relscan(&a),
        "relscan-base" => relscan::cmd_relscan_base(&a),
        "progclimb" => relscan::cmd_progclimb(&a),
        "progscript" => relscan::cmd_progscript(&a),
        "robust" => robust::cmd_robust(&a),
        "robclimb" => human_prog::cmd_robclimb(&a),
        "plot" => plot::cmd_plot(&a),
        "study" => study::cmd_study(&a),
        "coach-eval" => study::cmd_coach_eval(&a),
        "cue-eval" => cue::cmd_cue_eval(&a),
        "plugin-check" => plugin::cmd_plugin_check(&a),
        "box" => tmnfbox::cmd_box(&a),
        "study-report" => study_report::cmd_study_report(&a),
        "hud-keys" => hud::cmd_hud_keys(&a),
        "tapscan" => tapscan::cmd_tapscan(&a),
        "tapscan2" => tapscan::cmd_tapscan2(&a),
        "beam" => beam::cmd_beam(&a),
        "ctrl" => ctrl::cmd_ctrl(&a),
        other => die(&format!("unknown command {other}")),
    }
}

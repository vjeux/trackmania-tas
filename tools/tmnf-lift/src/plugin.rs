//! `plugin-check`: compiles the TMInterface overlay plugin (AngelScript) against
//! stand-ins for the parts of TMInterface's API it uses (cpp/asbridge.cpp),
//! drives it tick by tick with simulated attempts, and compares its verdict
//! with the Rust coach (coach.rs) on every attempt. Needs AS_SDK at build time.
use crate::Args;

pub fn cmd_plugin_check(a: &Args) {
    #[cfg(asbridge)]
    imp::run(a);
    #[cfg(not(asbridge))]
    {
        let _ = a;
        crate::die("built without AS_SDK: rebuild with AS_SDK=<AngelScript SDK folder> to run the plugin");
    }
}

#[cfg(asbridge)]
mod imp {
    use crate::bench::*;
    use crate::coach::{Coach, Phase, Verdict};
    use crate::ctrl::score_tick;
    use crate::fv::*;
    use crate::script;
    use crate::{die, Args};
    use std::collections::BTreeMap;
    use std::ffi::{c_char, c_void, CStr, CString};

    #[repr(C)]
    struct AsbState {
        race_time: i32,
        axis_x: [f32; 3],
        axis_y: [f32; 3],
        axis_z: [f32; 3],
        pos: [f32; 3],
        vel: [f32; 3],
        contact: [u8; 4],
        sliding: [u8; 4],
        gas: f32,
        brake: f32,
        steer: f32,
    }

    extern "C" {
        fn asb_new(plugin: *const c_char, err: *mut c_char, len: i32) -> *mut c_void;
        fn asb_init(b: *mut c_void, out: *mut c_char, len: i32) -> i32;
        fn asb_step(b: *mut c_void, s: *const AsbState) -> i32;
        fn asb_exec(b: *mut c_void, code: *const c_char) -> i32;
        fn asb_call_string(b: *mut c_void, decl: *const c_char, out: *mut c_char, len: i32) -> i32;
        fn asb_render(b: *mut c_void, out: *mut c_char, len: i32) -> i32;
        fn asb_messages(b: *mut c_void, out: *mut c_char, len: i32) -> i32;
        fn asb_free(b: *mut c_void);
    }

    fn buf_str(buf: &[u8]) -> String {
        CStr::from_bytes_until_nul(buf).map(|c| c.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// The coach verdict a plugin VerdictKey() names.
    fn category(key: &str) -> Option<Verdict> {
        Some(match key {
            "TooShallow" => Verdict::TooShallow,
            "TooSteep" => Verdict::TooSteep,
            "Airborne" => Verdict::Airborne,
            "NoBrake" => Verdict::NoBrake,
            "DidNotStick" => Verdict::DidNotStick,
            "NoRelease" => Verdict::NoRelease,
            "ReleasedSlipping" => Verdict::ReleasedSlipping,
            "ReleasedTouching" => Verdict::ReleasedTouching,
            "ReleasedNotRising" => Verdict::ReleasedNotRising,
            "AngleSpeedMismatch" => Verdict::AngleSpeedMismatch,
            "Steered" => Verdict::Steered,
            "SlippedInClimb" => Verdict::SlippedInClimb,
            "DriftedOut" => Verdict::DriftedOut,
            "RanOutOfSpeed" => Verdict::RanOutOfSpeed,
            "TopNoOver" => Verdict::TopNoOver,
            "Over" => Verdict::Over,
            "Unexplained" => Verdict::Unexplained,
            "NoContact" => Verdict::NoContact,
            _ => return None,
        })
    }

    pub fn run(a: &Args) {
        let plugin = CString::new(a.req("plugin")).unwrap();
        let mut err = vec![0u8; 1 << 16];
        let b = unsafe { asb_new(plugin.as_ptr(), err.as_mut_ptr() as *mut c_char, err.len() as i32) };
        let msgs = buf_str(&err);
        if !msgs.is_empty() {
            println!("compiler messages:\n{msgs}");
        }
        if b.is_null() {
            die("the plugin did not compile");
        }
        let mut out = vec![0u8; 1 << 16];
        let r = unsafe { asb_init(b, out.as_mut_ptr() as *mut c_char, out.len() as i32) };
        println!("compiled and initialised: {} (init {r})", buf_str(&out));
        if a.has("compile-only") {
            unsafe { asb_messages(b, out.as_mut_ptr() as *mut c_char, out.len() as i32) };
            print!("{}", buf_str(&out));
            unsafe { asb_free(b) };
            return;
        }

        let map = a.req("map");
        let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
        let canonical = base.canonical();
        let origin = script::origin_ms(&canonical);
        let family = a.req("family");
        let n: usize = a.num("n", 500);
        let mut rng = Rng(a.num("seed", 1u64) | 1);
        let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
        let cut: i64 = a.num("cut", if family == "tas" { 12400 } else { 12500 });
        let prefix = Prefix::new(&canonical, &text, cut).unwrap_or_else(|e| die(&e));
        let attempts = crate::study::make_attempts(a, family, n, &mut rng, &prefix, &canonical, origin, &text, cut);
        let mut w = Worker::new(&mut base, &prefix).unwrap();
        let limit_ms: i64 = a.num("limit-ms", 21000);
        let reset = CString::new("ResetAttempt(); g_lastTime = -1;").unwrap();
        let verdict_decl = CString::new("string VerdictKey()").unwrap();
        let render_attempt: usize = a.num("render-attempt", 0);
        let render_at: Vec<i64> = a.get("render-at").unwrap_or("").split(',').filter(|s| !s.is_empty()).map(|s| s.parse().unwrap()).collect();
        let mut agree: BTreeMap<(Verdict, Option<Verdict>), usize> = BTreeMap::new();
        let mut step_errors = 0usize;
        let mut sample: Option<(String, String)> = None;
        let mut msg = vec![0u8; 4096];
        let dbg_attempt: usize = a.num("debug-attempt", usize::MAX);
        let (dbg_from, dbg_to): (i64, i64) = (a.num("debug-from", 13280), a.num("debug-to", 13400));
        let dbg_code = CString::new("log(\"  plugin: phase \" + g_phase + \" onWall \" + g_liveOnWall + \" angle \" + g_liveAngle + \" others \" + g_liveOthers + \" axisMode \" + g_axisMode);").unwrap();
        for (k, at) in attempts.iter().enumerate() {
            unsafe { asb_exec(b, reset.as_ptr()) };
            w.restore_prefix();
            w.sim.set_inputs(&at.events).unwrap();
            let mut coach = Coach::default();
            let mut o = Outcome { contact_ms: -1, over_ms: -1, finish_ms: -1, ..Default::default() };
            loop {
                let s = match w.sim.step(1) {
                    Ok(s) => s,
                    Err(_) => break,
                };
                let t = s.time_ms as i64 - origin - script::TICK_MS;
                score_tick(&mut o, t, &s);
                coach.step(&s, t);
                let (ax, up, fw) = s.axes();
                let st = AsbState {
                    race_time: (t + 10) as i32,
                    axis_x: ax,
                    axis_y: up,
                    axis_z: fw,
                    pos: s.pos,
                    vel: s.vel,
                    contact: s.wheel_contact,
                    sliding: s.wheel_sliding,
                    gas: s.accelerate,
                    brake: s.brake,
                    steer: s.steering,
                };
                if unsafe { asb_step(b, &st) } != 0 {
                    step_errors += 1;
                }
                if k == render_attempt && render_at.contains(&t) {
                    unsafe { asb_render(b, out.as_mut_ptr() as *mut c_char, out.len() as i32) };
                    println!("---- attempt {k} at race time {t} ----\n{}", buf_str(&out));
                }
                if k == dbg_attempt && t >= dbg_from && t <= dbg_to {
                    let fl = crate::wheel_world(&s, 0);
                    println!("t {t} rust: on_wall {} fl ({:.2},{:.2},{:.3}) contact {:?} | coach phase {:?}", crate::coach::fl_on_wall(&s), fl[0], fl[1], fl[2], s.wheel_contact, coach.phase);
                    unsafe { asb_exec(b, dbg_code.as_ptr()) };
                    unsafe { asb_messages(b, out.as_mut_ptr() as *mut c_char, out.len() as i32) };
                    print!("{}", buf_str(&out));
                }
                if s.race_completed != 0 || t >= limit_ms || (t > 12000 && s.pos[1] < 55.0) || (coach.phase == Phase::Done && t > 12000 && o.over_ms < 0 && s.pos[1] < 64.6) {
                    break;
                }
                if o.contact_ms < 0 && t > 15500 {
                    break;
                }
            }
            unsafe { asb_call_string(b, verdict_decl.as_ptr(), msg.as_mut_ptr() as *mut c_char, msg.len() as i32) };
            let pm = buf_str(&msg);
            let rv = coach.verdict();
            *agree.entry((rv, category(&pm))).or_insert(0) += 1;
            if sample.is_none() && (k > 0 && rv == Verdict::TopNoOver || rv == Verdict::Over) {
                unsafe { asb_render(b, out.as_mut_ptr() as *mut c_char, out.len() as i32) };
                sample = Some((pm.clone(), buf_str(&out)));
            }
        }
        let same: usize = agree.iter().filter(|((r, p), _)| Some(*r) == *p).map(|(_, c)| c).sum();
        println!("{} attempts ({family}): plugin and Rust coach agree on {same}; plugin step errors {step_errors}", attempts.len());
        for ((r, p), c) in &agree {
            println!("{:>6}  rust: {:<45} plugin: {}", c, r.name(), p.map(|v| v.name()).unwrap_or("UNRECOGNISED"));
        }
        unsafe { asb_messages(b, out.as_mut_ptr() as *mut c_char, out.len() as i32) };
        let log = buf_str(&out);
        if !log.is_empty() {
            println!("plugin log / runtime messages:\n{log}");
        }
        if let Some((m, ui)) = sample {
            println!("\nexample verdict: {m}\nexample window:\n{ui}");
        }
        unsafe { asb_free(b) };
    }
}

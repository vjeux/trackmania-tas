//! Timing tolerance of a keyboard run: shift its key presses and releases
//! after the cut, one at a time (a sweep) or all at once with random human
//! timing noise (Monte Carlo), and measure how often the stick, the lift,
//! the top, the over and the finish still happen.
use crate::bench::*;
use crate::fv::*;
use crate::script;
use crate::{die, Args};

#[derive(Clone, Debug)]
struct KeyEv {
    t: i64,
    line: String, // "press left" etc.
}

fn split_script(text: &str, cut: i64) -> (Vec<String>, Vec<KeyEv>) {
    let mut fixed = Vec::new();
    let mut evs = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let mut it = l.splitn(2, char::is_whitespace);
        let t = it.next().unwrap_or("");
        let rest = it.next().unwrap_or("").trim().to_string();
        let ms = (t.parse::<f64>().unwrap_or(-1.0) * 1000.0).round() as i64;
        // keep the restatement lines at the cut (rel/steer 0/press up) fixed
        if ms > cut && (rest.starts_with("press") || rest.starts_with("rel")) {
            evs.push(KeyEv { t: ms, line: rest });
        } else {
            fixed.push(l.to_string());
        }
    }
    (fixed, evs)
}

fn assemble(fixed: &[String], evs: &[KeyEv]) -> String {
    let mut s = fixed.join("\n");
    s.push('\n');
    for e in evs {
        s.push_str(&format!("{} {}\n", script::fmt_time(e.t.max(0)), e.line));
    }
    s
}

#[derive(Clone, Copy, Default, Debug)]
struct Classes {
    stuck: bool,
    lift: bool,
    top: bool,
    over: bool,
    finish: bool,
    fin_ms: i64,
}

fn classify(o: &Outcome) -> Classes {
    Classes {
        stuck: o.stuck_ticks >= 50,
        lift: o.y_max >= 70.0,
        top: o.y_max >= 79.0,
        over: o.over_ms >= 0,
        finish: o.finish_ms >= 0,
        fin_ms: o.finish_ms,
    }
}

pub fn cmd_robust(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let text = std::fs::read_to_string(a.req("script")).unwrap_or_else(|e| die(&e.to_string()));
    let cut: i64 = a.num("cut", 12500);
    let threads: usize = a.num("threads", 38);
    let prefix = Prefix::new(&canonical, &text, cut).unwrap_or_else(|e| die(&e));
    let (fixed, evs) = split_script(&text, cut);
    let opts = EvalOpts { limit_ms: a.num("limit-ms", 24000), contact_deadline_ms: 99999, trace: false };
    eprintln!("{} key events after {}", evs.len(), script::fmt_time(cut));
    let eval_text = |w: &mut Worker, s: &str| -> Outcome {
        let cmds = match script::parse(s) {
            Ok(c) => c,
            Err(_) => return Outcome::default(),
        };
        let ev = script::build_events(&canonical, &cmds);
        w.eval_events(&ev, &opts, None)
    };
    // baseline
    let mut w0 = Worker::new(&mut base, &prefix).unwrap();
    let o0 = eval_text(&mut w0, &assemble(&fixed, &evs));
    println!("UNPERTURBED: {}", o0.row());
    let mode = a.get("mode").unwrap_or("both");
    if mode == "sweep" || mode == "both" {
        let deltas: Vec<i64> = (-10..=10).map(|k| k * 10).collect();
        let jobs: Vec<(usize, i64)> = (0..evs.len()).flat_map(|i| deltas.iter().map(move |&d| (i, d))).collect();
        let outs = run_parallel(&mut base, &prefix, threads, &jobs, |w, &(i, d)| {
            let mut e = evs.clone();
            e[i].t = (e[i].t + d).max(cut + 10);
            e.sort_by_key(|x| x.t);
            eval_text(w, &assemble(&fixed, &e))
        });
        println!("\nSINGLE-KEY SHIFT (ms): cell = F finish, O over, T top (y>=79), L lift (y>=70), s stuck only, . nothing");
        print!("{:>28}", "event \\ shift");
        for d in &deltas {
            print!("{:>4}", d);
        }
        println!("   window(lift)");
        for (i, e) in evs.iter().enumerate() {
            print!("{:>8} {:<19}", script::fmt_time(e.t), e.line);
            let mut lo = i64::MAX;
            let mut hi = i64::MIN;
            for (k, d) in deltas.iter().enumerate() {
                let c = classify(&outs[i * deltas.len() + k]);
                let ch = if c.finish { 'F' } else if c.over { 'O' } else if c.top { 'T' } else if c.lift { 'L' } else if c.stuck { 's' } else { '.' };
                if c.lift {
                    lo = lo.min(*d);
                    hi = hi.max(*d);
                }
                print!("{:>4}", ch);
            }
            if lo <= hi {
                println!("   {lo}..{hi}");
            } else {
                println!("   none");
            }
        }
    }
    if mode == "mc" || mode == "both" {
        let n: usize = a.num("samples", 2000);
        println!("\nMONTE CARLO: every key event shifted by normal noise (sigma), rounded to 10 ms; {n} runs each");
        println!("{:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>10}", "sigma", "stuck", "lift", "top", "over", "finish", "median fin");
        for sigma in a.get("sigmas").unwrap_or("10,20,30,50").split(',').map(|s| s.parse::<f64>().unwrap()) {
            let mut rng = Rng(0x5EED + sigma as u64);
            let jobs: Vec<Vec<i64>> = (0..n)
                .map(|_| {
                    evs.iter()
                        .map(|_| {
                            // Box-Muller
                            let u1 = rng.f().max(1e-12);
                            let u2 = rng.f();
                            let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
                            ((z * sigma / 10.0).round() as i64) * 10
                        })
                        .collect()
                })
                .collect();
            let outs = run_parallel(&mut base, &prefix, threads, &jobs, |w, shifts| {
                let mut e = evs.clone();
                for (k, s) in shifts.iter().enumerate() {
                    e[k].t = (e[k].t + s).max(cut + 10);
                }
                e.sort_by_key(|x| x.t);
                eval_text(w, &assemble(&fixed, &e))
            });
            let cs: Vec<Classes> = outs.iter().map(classify).collect();
            let pct = |f: &dyn Fn(&Classes) -> bool| 100.0 * cs.iter().filter(|c| f(c)).count() as f64 / n as f64;
            let mut fins: Vec<i64> = cs.iter().filter(|c| c.finish).map(|c| c.fin_ms).collect();
            fins.sort();
            let med = fins.get(fins.len() / 2).map(|v| format!("{:.2}", *v as f64 / 1000.0)).unwrap_or("-".into());
            println!("{:>6}ms {:>7.1}% {:>7.1}% {:>7.1}% {:>7.1}% {:>7.1}% {:>10}", sigma, pct(&|c| c.stuck), pct(&|c| c.lift), pct(&|c| c.top), pct(&|c| c.over), pct(&|c| c.finish), med);
        }
    }
}

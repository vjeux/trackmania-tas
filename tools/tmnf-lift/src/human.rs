//! Human replays: fetching them from TMNF Exchange and reading their state at
//! the checkpoint (the human "prefix" the wall trick starts from).
use crate::fv::*;
use crate::script;
use crate::{die, Args};
use std::process::Command;

const UA: &str = "vjeux-agent (A07 TAS research; contact via trackmania-tas GitHub)";

fn curl(url: &str, out: Option<&str>) -> Result<Vec<u8>, String> {
    let mut c = Command::new("curl");
    c.args(["-sS", "-L", "--fail", "-H", &format!("User-Agent: {UA}")]);
    for v in ["https_proxy", "http_proxy", "HTTPS_PROXY"] {
        c.env(v, std::env::var("FETCH_PROXY").unwrap_or_else(|_| "http://fwdproxy:8080".to_string()));
    }
    if let Some(o) = out {
        c.args(["-o", o]);
    }
    c.arg(url);
    let r = c.output().map_err(|e| e.to_string())?;
    if !r.status.success() {
        return Err(format!("curl {url}: {}", String::from_utf8_lossy(&r.stderr)));
    }
    Ok(r.stdout)
}

/// Minimal scan of TMX's replay list JSON: (ReplayId, user, ReplayTime).
fn scan_list(json: &str) -> Vec<(u64, String, u64)> {
    let mut out = Vec::new();
    for chunk in json.split("{\"ReplayId\":").skip(1) {
        let id: u64 = chunk.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0);
        let name = chunk.split("\"Name\":\"").nth(1).map(|s| s.split('"').next().unwrap_or("").to_string()).unwrap_or_default();
        let time: u64 = chunk
            .split("\"ReplayTime\":")
            .nth(1)
            .map(|s| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0))
            .unwrap_or(0);
        if id > 0 {
            out.push((id, name, time));
        }
    }
    out
}

pub fn cmd_fetch(a: &Args) {
    let track: u64 = a.num("track", 2251);
    let count: usize = a.num("count", 100);
    let dir = a.req("out");
    std::fs::create_dir_all(dir).unwrap_or_else(|e| die(&e.to_string()));
    let url = format!("https://tmnf.exchange/api/replays?trackId={track}&best=1&count={count}&fields=ReplayId%2CUser.Name%2CReplayTime");
    let list = String::from_utf8(curl(&url, None).unwrap_or_else(|e| die(&e))).unwrap_or_default();
    let rows = scan_list(&list);
    let mut index = String::from("replay_id\tuser\treplay_time_ms\tfile\n");
    for (i, (id, name, time)) in rows.iter().enumerate() {
        let file = format!("{dir}/r{id}.Replay.Gbx");
        if !std::path::Path::new(&file).exists() {
            if let Err(e) = curl(&format!("https://tmnf.exchange/recordgbx/{id}"), Some(&file)) {
                eprintln!("{e}");
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(600));
        }
        index.push_str(&format!("{id}\t{name}\t{time}\t{file}\n"));
        eprintln!("{}/{} r{id} {name} {time}", i + 1, rows.len());
    }
    std::fs::write(format!("{dir}/index.tsv"), index).unwrap();
}

/// For each replay: its inputs as a script, whether they are keyboard-only,
/// and the car state where it takes the checkpoint.
pub fn cmd_prefixes(a: &Args) {
    let map = a.req("map");
    let dir = a.req("dir");
    let out_dir = a.req("out");
    std::fs::create_dir_all(out_dir).unwrap();
    let index = std::fs::read_to_string(format!("{dir}/index.tsv")).unwrap_or_else(|e| die(&e.to_string()));
    let mut sim = Sim::open(&a.packs(), map, 40000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = sim.canonical();
    let origin = script::origin_ms(&canonical);
    println!("replay_id\tuser\tfinish_ms\tsim_finish_ms\tkeyboard\tanalog_values\tcp_ms\tcp_kmh\tcp_x\tcp_z\tcp_heading_deg\tscript");
    for line in index.lines().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 4 {
            continue;
        }
        let (id, user, rtime, file) = (f[0], f[1], f[2], f[3]);
        let rep = match Sim::open(&a.packs(), file, 0, Backend::Reference, 1) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("r{id}: {e}");
                continue;
            }
        };
        let ev = rep.read_inputs();
        let rorigin = script::origin_ms(&ev);
        let text = script::format_events(&ev, rorigin);
        let path = format!("{out_dir}/r{id}.txt");
        std::fs::write(&path, &text).unwrap();
        let mut analog: Vec<i32> = ev.iter().filter(|e| e.action == ACT_STEER && e.kind == KIND_ANALOG).map(|e| e.analog).collect();
        analog.sort();
        analog.dedup();
        let keyboard = analog.iter().all(|v| v.abs() == 65536 || *v == 0);
        let cmds = match script::parse(&text) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("r{id}: {e}");
                continue;
            }
        };
        let events = script::build_events(&canonical, &cmds);
        sim.reset().unwrap();
        sim.set_inputs(&events).unwrap();
        let mut cp: Option<(i64, State)> = None;
        let mut fin = -1i64;
        loop {
            let s = sim.step(1).unwrap();
            let t = s.time_ms as i64 - origin - script::TICK_MS;
            if s.cps >= 1 && cp.is_none() {
                cp = Some((t, s));
            }
            if s.race_completed != 0 {
                fin = s.finish_time_ms as i64;
                break;
            }
            if t > 39000 {
                break;
            }
        }
        let (cpt, cps) = cp.unwrap_or((-1, State::default()));
        let (_, _, fwd) = cps.axes();
        let heading = fwd[0].atan2(-fwd[2]).to_degrees();
        println!(
            "{id}\t{user}\t{rtime}\t{fin}\t{}\t{}\t{cpt}\t{:.1}\t{:.2}\t{:.2}\t{:.1}\t{path}",
            if keyboard { "yes" } else { "no" },
            analog.len(),
            cps.speed_kmh(),
            cps.pos[0],
            cps.pos[2],
            heading
        );
    }
}

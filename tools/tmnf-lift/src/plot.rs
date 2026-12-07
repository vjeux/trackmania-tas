//! Side-view plot of runs on A07-Race's climb wall: x along the corridor
//! (285..455 m) vs height (63..83 m), one colour per script, with the wall
//! top (y 80) and the finish-area x range (416..448) drawn. Writes a PPM and
//! converts it to PNG with ffmpeg.
use crate::bench::*;
use crate::fv::*;
use crate::script;
use crate::{die, Args};

const COLORS: [[u8; 3]; 6] = [[230, 57, 70], [29, 120, 245], [46, 160, 67], [245, 158, 11], [147, 51, 234], [20, 20, 20]];

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Canvas {
        Canvas { w, h, px: vec![255; w * h * 3] }
    }
    fn set(&mut self, x: i64, y: i64, c: [u8; 3]) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let i = (y as usize * self.w + x as usize) * 3;
            self.px[i..i + 3].copy_from_slice(&c);
        }
    }
    fn dot(&mut self, x: i64, y: i64, r: i64, c: [u8; 3]) {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r {
                    self.set(x + dx, y + dy, c);
                }
            }
        }
    }
    fn line(&mut self, x0: i64, y0: i64, x1: i64, y1: i64, c: [u8; 3], r: i64) {
        let n = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for k in 0..=n {
            let x = x0 + (x1 - x0) * k / n;
            let y = y0 + (y1 - y0) * k / n;
            self.dot(x, y, r, c);
        }
    }
    fn rect(&mut self, x0: i64, y0: i64, x1: i64, y1: i64, c: [u8; 3]) {
        for y in y0.min(y1)..=y0.max(y1) {
            for x in x0.min(x1)..=x0.max(x1) {
                self.set(x, y, c);
            }
        }
    }
}

pub fn cmd_plot(a: &Args) {
    let map = a.req("map");
    let mut base = Sim::open(&a.packs(), map, 30000, Backend::OptimizedCpu, 0).unwrap_or_else(|e| die(&e));
    let canonical = base.canonical();
    let (w, h) = (1600usize, 700usize);
    let nlx_mode = a.get("metric") == Some("nlx");
    let (x0, x1, y0, y1) = if nlx_mode { (a.num("from-ms", 12500) as f32, a.num("to-ms", 17000) as f32, 0.3f32, 0.85f32) } else { (285.0f32, 455.0f32, 63.0f32, 83.0f32) };
    let sx = |x: f32| ((x - x0) / (x1 - x0) * (w as f32 - 80.0) + 60.0) as i64;
    let sy = |y: f32| ((y1 - y) / (y1 - y0) * (h as f32 - 60.0) + 20.0) as i64;
    let mut cv = Canvas::new(w, h);
    if nlx_mode {
        // time grid every 0.5 s, |nlx| grid every 0.05, the 0.7071 acceptance limit
        let mut t = (x0 / 500.0).ceil() * 500.0;
        while t <= x1 {
            cv.line(sx(t), sy(y0), sx(t), sy(y1), [225, 225, 225], 0);
            t += 500.0;
        }
        let mut g = 0.3f32;
        while g <= 0.851 {
            cv.line(sx(x0), sy(g), sx(x1), sy(g), [225, 225, 225], 0);
            g += 0.05;
        }
        cv.rect(sx(x0), sy(y1), sx(x1), sy(0.7071), [255, 236, 236]);
        cv.line(sx(x0), sy(0.7071), sx(x1), sy(0.7071), [200, 40, 40], 1);
    } else {
        // finish-area x range, floor, wall top, grid every 10 m / 2 m
        cv.rect(sx(416.0), sy(y1), sx(448.0), sy(y0), [236, 253, 240]);
        for gx in (290..=450).step_by(10) {
            cv.line(sx(gx as f32), sy(y0), sx(gx as f32), sy(y1), [225, 225, 225], 0);
        }
        for gy in (64..=82).step_by(2) {
            cv.line(sx(x0), sy(gy as f32), sx(x1), sy(gy as f32), [225, 225, 225], 0);
        }
        cv.line(sx(288.0), sy(80.0), sx(448.0), sy(80.0), [90, 90, 90], 2);
        cv.line(sx(x0), sy(64.0), sx(x1), sy(64.0), [90, 90, 90], 2);
    }
    let from: i64 = a.num("from-ms", 12500);
    let to: i64 = a.num("to-ms", 21000);
    for (k, path) in a.req("scripts").split(',').enumerate() {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| die(&e.to_string()));
        let ev = script::build_events(&canonical, &script::parse(&text).unwrap_or_else(|e| die(&e)));
        let prefix = Prefix::new(&canonical, &text, 1000).unwrap();
        let mut wk = Worker::new(&mut base, &prefix).unwrap();
        let mut tr = Vec::new();
        wk.eval_events(&ev, &EvalOpts { limit_ms: to, contact_deadline_ms: 99999, trace: true }, Some(&mut tr));
        let c = COLORS[k % COLORS.len()];
        let mut prev: Option<(i64, i64)> = None;
        for (t, s) in &tr {
            let fl = crate::wheel_world(s, 0);
            let on_wall = s.wheel_contact[0] != 0 && fl[2] < WALL_Z + WHEEL_R + 0.05;
            if nlx_mode {
                if *t < from || *t > to || !on_wall {
                    prev = None;
                    continue;
                }
            } else if *t < from || *t > to || s.pos[2] < 470.0 || s.pos[0] < x0 || s.pos[0] > x1 {
                prev = None;
                continue;
            }
            let p = if nlx_mode { (sx(*t as f32), sy(s.axes().0[2].abs())) } else { (sx(s.pos[0]), sy(s.pos[1])) };
            if let Some(q) = prev {
                cv.line(q.0, q.1, p.0, p.1, c, 2);
            }
            // a tick mark every 0.5 s of race time
            if t % 500 == 0 {
                cv.dot(p.0, p.1, 6, c);
            }
            prev = Some(p);
        }
        eprintln!("{path}: colour {:?}", c);
    }
    let ppm = format!("{}.ppm", a.req("out"));
    let mut data = format!("P6\n{} {}\n255\n", w, h).into_bytes();
    data.extend_from_slice(&cv.px);
    std::fs::write(&ppm, data).unwrap();
    let st = std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-i", &ppm, a.req("out")]).status().unwrap();
    if st.success() {
        let _ = std::fs::remove_file(&ppm);
    }
}

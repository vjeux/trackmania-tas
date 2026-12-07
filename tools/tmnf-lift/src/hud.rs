//! Read the keyboard input display out of a ForeverTAS/TMInterface clip:
//! sample the four key boxes per frame and classify their colour.
use crate::{die, Args};
use std::process::Command;

fn frame_times(video: &str) -> Vec<f64> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time", "-of", "csv=p=0", video])
        .output()
        .unwrap_or_else(|e| die(&e.to_string()));
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().trim_end_matches(',').parse::<f64>().ok()).collect()
}

fn box_colours(video: &str, x: u32, y: u32, size: u32) -> Vec<[f32; 3]> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i", video, "-vf", &format!("crop={size}:{size}:{}:{}", x - size / 2, y - size / 2), "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .output()
        .unwrap_or_else(|e| die(&e.to_string()));
    let per = (size * size * 3) as usize;
    out.stdout
        .chunks(per)
        .filter(|c| c.len() == per)
        .map(|c| {
            let mut s = [0f32; 3];
            for px in c.chunks(3) {
                for k in 0..3 {
                    s[k] += px[k] as f32;
                }
            }
            let n = (size * size) as f32;
            [s[0] / n, s[1] / n, s[2] / n]
        })
        .collect()
}

fn classify(c: [f32; 3]) -> char {
    let [r, g, b] = c;
    if g > 180.0 && r < 120.0 && b < 120.0 {
        'G' // green: accelerate pressed
    } else if r > 200.0 && g > 120.0 && g < 200.0 && b < 90.0 {
        'O' // orange: steer pressed
    } else if r > 180.0 && g < 90.0 && b < 90.0 {
        'R' // red: brake pressed
    } else if r > 200.0 && g > 200.0 && b > 200.0 {
        '.' // white: released
    } else {
        '?'
    }
}

pub fn cmd_hud_keys(a: &Args) {
    let video = a.req("video");
    let t0: f64 = a.num("race-start", 0.0);
    let rate: f64 = a.num("race-per-video-s", 1.0);
    let size: u32 = a.num("size", 8);
    let boxes: Vec<(String, u32, u32)> = a
        .req("boxes")
        .split(';')
        .map(|b| {
            let (name, xy) = b.split_once(':').unwrap();
            let (x, y) = xy.split_once(',').unwrap();
            (name.to_string(), x.parse().unwrap(), y.parse().unwrap())
        })
        .collect();
    let times = frame_times(video);
    let cols: Vec<Vec<[f32; 3]>> = boxes.iter().map(|(_, x, y)| box_colours(video, *x, *y, size)).collect();
    print!("frame\tpts\trace");
    for (n, _, _) in &boxes {
        print!("\t{n}");
    }
    println!("\traw");
    let n = cols.iter().map(|c| c.len()).min().unwrap_or(0);
    for i in 0..n {
        let pts = times.get(i).copied().unwrap_or(0.0) - times.first().copied().unwrap_or(0.0);
        print!("{i}\t{pts:.3}\t{:.3}", t0 + pts * rate);
        let mut raw = String::new();
        for c in &cols {
            print!("\t{}", classify(c[i]));
            raw.push_str(&format!(" {:.0}/{:.0}/{:.0}", c[i][0], c[i][1], c[i][2]));
        }
        println!("\t{raw}");
    }
}

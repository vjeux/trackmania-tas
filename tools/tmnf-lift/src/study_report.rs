//! Turn `study` logs into what a player needs to know: success rates by the
//! car's state at the wall contact and at the brake release, and a small
//! decision tree (plain thresholds) that separates climbs from failures.
use crate::{die, Args};

struct Table {
    header: Vec<String>,
    rows: Vec<Vec<f64>>,
}

fn load(paths: &str) -> Table {
    let mut header: Vec<String> = Vec::new();
    let mut rows = Vec::new();
    for p in paths.split(',') {
        let text = std::fs::read_to_string(p).unwrap_or_else(|e| die(&format!("{p}: {e}")));
        let mut lines = text.lines();
        let h: Vec<String> = lines.next().unwrap_or("").split('\t').map(|s| s.to_string()).collect();
        if header.is_empty() {
            header = h;
        }
        for l in lines {
            rows.push(l.split('\t').map(|v| v.parse::<f64>().unwrap_or(f64::NAN)).collect());
        }
    }
    Table { header, rows }
}

impl Table {
    fn col(&self, name: &str) -> usize {
        self.header.iter().position(|h| h == name).unwrap_or_else(|| die(&format!("no column {name}")))
    }
    /// Keep rows matching every `col>=v` / `col<v` clause of a comma list.
    fn filter(&mut self, spec: Option<&str>) {
        let Some(spec) = spec else { return };
        for clause in spec.split(',').filter(|c| !c.is_empty()) {
            let (name, ge, v) = if let Some((n, v)) = clause.split_once(">=") { (n, true, v) } else if let Some((n, v)) = clause.split_once('<') { (n, false, v) } else { die(&format!("bad filter {clause}")) };
            let c = self.col(name.trim());
            let v: f64 = v.trim().parse().unwrap_or_else(|_| die(&format!("bad value in {clause}")));
            self.rows.retain(|r| if ge { r[c] >= v } else { r[c] < v });
        }
        eprintln!("filter {spec}: {} rows", self.rows.len());
    }
}

fn rate_table(title: &str, xs: &[f64], ys: &[Vec<bool>], labels: &[&str], edges: &[f64]) {
    println!("\n{title}");
    print!("{:>16} {:>8}", "bin", "n");
    for l in labels {
        print!(" {:>8}", l);
    }
    println!();
    for b in 0..=edges.len() {
        let lo = if b == 0 { f64::NEG_INFINITY } else { edges[b - 1] };
        let hi = if b == edges.len() { f64::INFINITY } else { edges[b] };
        let idx: Vec<usize> = (0..xs.len()).filter(|&i| xs[i] >= lo && xs[i] < hi).collect();
        if idx.is_empty() {
            continue;
        }
        let name = if b == 0 { format!("< {hi}") } else if b == edges.len() { format!(">= {lo}") } else { format!("{lo} .. {hi}") };
        print!("{:>16} {:>8}", name, idx.len());
        for y in ys {
            let k = idx.iter().filter(|&&i| y[i]).count();
            print!(" {:>7.1}%", 100.0 * k as f64 / idx.len() as f64);
        }
        println!();
    }
}

fn rate_table2(title: &str, a: &[f64], b: &[f64], keep: &[bool], y: &[bool], ea: &[f64], eb: &[f64], na: &str, nb: &str) {
    println!("\n{title}");
    print!("{:>14} |", format!("{na} \\ {nb}"));
    for j in 0..=eb.len() {
        let lo = if j == 0 { f64::NEG_INFINITY } else { eb[j - 1] };
        let hi = if j == eb.len() { f64::INFINITY } else { eb[j] };
        let name = if j == 0 { format!("<{hi}") } else if j == eb.len() { format!(">={lo}") } else { format!("{lo}..{hi}") };
        print!(" {:>13}", name);
    }
    println!();
    for i in 0..=ea.len() {
        let lo = if i == 0 { f64::NEG_INFINITY } else { ea[i - 1] };
        let hi = if i == ea.len() { f64::INFINITY } else { ea[i] };
        let name = if i == 0 { format!("<{hi}") } else if i == ea.len() { format!(">={lo}") } else { format!("{lo}..{hi}") };
        print!("{:>14} |", name);
        for j in 0..=eb.len() {
            let blo = if j == 0 { f64::NEG_INFINITY } else { eb[j - 1] };
            let bhi = if j == eb.len() { f64::INFINITY } else { eb[j] };
            let idx: Vec<usize> = (0..a.len()).filter(|&k| keep[k] && a[k] >= lo && a[k] < hi && b[k] >= blo && b[k] < bhi).collect();
            if idx.is_empty() {
                print!(" {:>13}", "-");
            } else {
                let p = idx.iter().filter(|&&k| y[k]).count();
                print!(" {:>13}", format!("{:.0}% ({})", 100.0 * p as f64 / idx.len() as f64, idx.len()));
            }
        }
        println!();
    }
}

struct Node {
    feat: usize,
    thr: f64,
    left: Option<Box<Node>>,
    right: Option<Box<Node>>,
    n: usize,
    pos: usize,
}

fn gini(pos: usize, n: usize) -> f64 {
    if n == 0 {
        return 0.0;
    }
    let p = pos as f64 / n as f64;
    2.0 * p * (1.0 - p)
}

fn grow(x: &[Vec<f64>], y: &[bool], idx: &[usize], depth: usize, min_leaf: usize) -> Node {
    let n = idx.len();
    let pos = idx.iter().filter(|&&i| y[i]).count();
    let mut node = Node { feat: usize::MAX, thr: 0.0, left: None, right: None, n, pos };
    if depth == 0 || pos == 0 || pos == n || n < 2 * min_leaf {
        return node;
    }
    let base = gini(pos, n) * n as f64;
    let mut best = (base - 1e-9, usize::MAX, 0.0);
    for f in 0..x[0].len() {
        let mut vals: Vec<(f64, bool)> = idx.iter().map(|&i| (x[i][f], y[i])).filter(|v| v.0.is_finite()).collect();
        if vals.len() < 2 * min_leaf {
            continue;
        }
        vals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let total_pos = vals.iter().filter(|v| v.1).count();
        let m = vals.len();
        let mut lp = 0usize;
        for k in 0..m - 1 {
            if vals[k].1 {
                lp += 1;
            }
            let ln = k + 1;
            if ln < min_leaf || m - ln < min_leaf || vals[k].0 == vals[k + 1].0 {
                continue;
            }
            let g = gini(lp, ln) * ln as f64 + gini(total_pos - lp, m - ln) * (m - ln) as f64;
            if g < best.0 {
                best = (g, f, 0.5 * (vals[k].0 + vals[k + 1].0));
            }
        }
    }
    if best.1 == usize::MAX {
        return node;
    }
    let (f, thr) = (best.1, best.2);
    let l: Vec<usize> = idx.iter().copied().filter(|&i| x[i][f] < thr).collect();
    let r: Vec<usize> = idx.iter().copied().filter(|&i| !(x[i][f] < thr)).collect();
    node.feat = f;
    node.thr = thr;
    node.left = Some(Box::new(grow(x, y, &l, depth - 1, min_leaf)));
    node.right = Some(Box::new(grow(x, y, &r, depth - 1, min_leaf)));
    node
}

fn print_tree(nd: &Node, names: &[&str], path: &mut Vec<String>) {
    match (&nd.left, &nd.right) {
        (Some(l), Some(r)) => {
            path.push(format!("{} < {:.2}", names[nd.feat], nd.thr));
            print_tree(l, names, path);
            path.pop();
            path.push(format!("{} >= {:.2}", names[nd.feat], nd.thr));
            print_tree(r, names, path);
            path.pop();
        }
        _ => {
            println!("  {:>6.1}%  (n={:>7})  {}", 100.0 * nd.pos as f64 / nd.n.max(1) as f64, nd.n, if path.is_empty() { "all".to_string() } else { path.join(" and ") });
        }
    }
}

pub fn cmd_study_report(a: &Args) {
    let depth: usize = a.num("depth", 3);
    let min_leaf: usize = a.num("min-leaf", 200);
    if let Some(rp) = a.get("releases") {
        let mut t = load(rp);
        t.filter(a.get("release-filter"));
        let g = |name: &str| -> Vec<f64> {
            let c = t.col(name);
            t.rows.iter().map(|r| r[c]).collect()
        };
        let y = g("y_max");
        let lift: Vec<bool> = y.iter().map(|v| *v >= 70.0).collect();
        let top: Vec<bool> = y.iter().map(|v| *v >= 79.0).collect();
        let over: Vec<bool> = g("over_ms").iter().map(|v| *v >= 0.0).collect();
        let n = y.len();
        println!(
            "RELEASES: {n} release moments (front-left wheel on the wall); lift >= 70 m: {} ({:.2}%), top >= 79 m: {:.2}%, over: {:.2}%",
            lift.iter().filter(|v| **v).count(),
            100.0 * lift.iter().filter(|v| **v).count() as f64 / n as f64,
            100.0 * top.iter().filter(|v| **v).count() as f64 / n as f64,
            100.0 * over.iter().filter(|v| **v).count() as f64 / n as f64
        );
        let ys = vec![lift.clone(), top.clone(), over.clone()];
        let labels = ["lift", "top", "over"];
        rate_table("by the car's angle into the wall at release (deg; the engine rejects the wheel below 45)", &g("angle"), &ys, &labels, &[45.0, 47.5, 50.0, 52.5, 55.0, 57.5, 60.0, 65.0, 70.0]);
        rate_table("by how fast that angle changes (deg/s; negative = swinging out toward 45)", &g("dangle"), &ys, &labels, &[-60.0, -30.0, -15.0, -5.0, 5.0, 15.0, 30.0, 60.0]);
        rate_table("by speed at release (km/h)", &g("kmh"), &ys, &labels, &[60.0, 80.0, 100.0, 110.0, 120.0, 130.0, 140.0, 160.0]);
        rate_table("by vertical speed at release (m/s)", &g("vy"), &ys, &labels, &[-2.0, -0.5, 0.5, 2.0, 4.0, 6.0, 8.0]);
        rate_table("by the front-left wheel slipping at release (0 grip, 1 slipping)", &g("fl_slip"), &ys, &labels, &[0.5]);
        let other: Vec<f64> = g("wheels").iter().map(|w| ((*w as u32) & 0b1110).count_ones() as f64).collect();
        rate_table("by other wheels touching something at release (count)", &other, &ys, &labels, &[0.5, 1.5, 2.5]);
        rate_table("by brake input held up to the release (0/1)", &g("brake"), &ys, &labels, &[0.5]);
        rate_table("by height of the car at release (m; floor 64)", &g("y"), &ys, &labels, &[64.2, 64.5, 65.0, 66.0, 68.0]);
        let slip = g("fl_slip");
        let clean: Vec<bool> = (0..n).map(|i| slip[i] < 0.5 && other[i] < 0.5).collect();
        let all: Vec<bool> = vec![true; n];
        rate_table2("LIFT rate by angle into the wall x vertical speed at release, front-left wheel gripping and the other three in the air (count in brackets)", &g("angle"), &g("vy"), &clean, &lift, &[45.0, 50.0, 55.0, 60.0, 65.0, 70.0], &[0.0, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0], "angle", "vy");
        rate_table2("LIFT rate by angle x vertical speed, all releases", &g("angle"), &g("vy"), &all, &lift, &[45.0, 50.0, 55.0, 60.0, 65.0, 70.0], &[0.0, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0], "angle", "vy");
        rate_table2("TOP rate by angle x vertical speed, gripping, others in the air", &g("angle"), &g("vy"), &clean, &top, &[45.0, 50.0, 55.0, 60.0, 65.0, 70.0], &[0.0, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0], "angle", "vy");
        rate_table2("LIFT rate by angle x angle change rate (deg/s), gripping, others in the air", &g("angle"), &g("dangle"), &clean, &lift, &[45.0, 50.0, 55.0, 60.0, 65.0, 70.0], &[-30.0, -15.0, -5.0, 5.0, 15.0, 30.0], "angle", "dangle");
        rate_table2("LIFT rate by angle x speed (km/h), gripping, others in the air", &g("angle"), &g("kmh"), &clean, &lift, &[45.0, 50.0, 55.0, 60.0, 65.0], &[80.0, 90.0, 100.0, 110.0, 120.0, 130.0, 140.0], "angle", "kmh");
        rate_table2("LIFT rate by speed x vertical speed, gripping, others in the air", &g("kmh"), &g("vy"), &clean, &lift, &[80.0, 100.0, 120.0, 140.0, 160.0], &[0.0, 1.0, 2.0, 3.0, 4.0, 6.0], "kmh", "vy");
        let names = ["angle", "dangle", "kmh", "vy", "fl_slip", "other_wheels", "ly", "lz", "y"];
        let cols: Vec<Vec<f64>> = vec![g("angle"), g("dangle"), g("kmh"), g("vy"), g("fl_slip"), other.clone(), g("ly"), g("lz"), g("y")];
        let x: Vec<Vec<f64>> = (0..n).map(|i| cols.iter().map(|c| c[i]).collect()).collect();
        let idx: Vec<usize> = (0..n).collect();
        for (label, yy) in [("lift >= 70 m", &lift), ("top >= 79 m", &top)] {
            println!("\nDECISION TREE for {label} (depth {depth}, leaves >= {min_leaf}):");
            let tree = grow(&x, yy, &idx, depth, min_leaf);
            print_tree(&tree, &names, &mut Vec::new());
        }
    }
    if let Some(ap) = a.get("attempts") {
        let mut t = load(ap);
        t.filter(a.get("attempt-filter"));
        let g = |name: &str| -> Vec<f64> {
            let c = t.col(name);
            t.rows.iter().map(|r| r[c]).collect()
        };
        let contact = g("contact_ms");
        let keep: Vec<usize> = (0..contact.len()).filter(|&i| contact[i] >= 0.0).collect();
        let pick = |v: Vec<f64>| -> Vec<f64> { keep.iter().map(|&i| v[i]).collect() };
        let stuck = pick(g("stuck_ticks"));
        let stick: Vec<bool> = stuck.iter().map(|v| *v >= 50.0).collect();
        let climbable: Vec<bool> = pick(g("n_lift")).iter().map(|v| *v >= 1.0).collect();
        let own_lift: Vec<bool> = pick(g("y_max")).iter().map(|v| *v >= 70.0).collect();
        let n = keep.len();
        println!(
            "\nATTEMPTS: {} with a wall contact of {}; climbable (some release climbs) {}; stuck >= 0.5 s: {:.1}%, some brake release climbs: {:.1}%, own inputs climb: {:.1}%",
            n,
            contact.len(),
            climbable.iter().filter(|v| **v).count(),
            100.0 * stick.iter().filter(|v| **v).count() as f64 / n.max(1) as f64,
            100.0 * climbable.iter().filter(|v| **v).count() as f64 / n.max(1) as f64,
            100.0 * own_lift.iter().filter(|v| **v).count() as f64 / n.max(1) as f64
        );
        let ys = vec![stick.clone(), climbable.clone(), own_lift.clone()];
        let labels = ["stuck", "climbable", "climbed"];
        rate_table("by the car's angle into the wall at first contact (deg)", &pick(g("c_angle")), &ys, &labels, &[40.0, 45.0, 50.0, 52.5, 55.0, 57.5, 60.0, 65.0, 70.0]);
        rate_table("by direction of travel into the wall at first contact (deg; 0 = along it)", &pick(g("c_approach")), &ys, &labels, &[20.0, 30.0, 40.0, 45.0, 50.0, 55.0, 60.0, 70.0]);
        rate_table("by speed at first contact (km/h)", &pick(g("c_kmh")), &ys, &labels, &[200.0, 220.0, 230.0, 240.0, 250.0, 260.0, 270.0, 280.0]);
        rate_table("by where along the wall (x, m)", &pick(g("c_x")), &ys, &labels, &[295.0, 300.0, 305.0, 310.0, 315.0, 320.0, 330.0]);
        let air: Vec<f64> = pick(g("c_wheels")).iter().map(|w| ((*w as u32) & 0b1110).count_ones() as f64).collect();
        rate_table("by other wheels on the ground at first contact (count; 0 = airborne)", &air, &ys, &labels, &[0.5, 1.5, 2.5]);
        rate_table("by vertical speed at first contact (m/s)", &pick(g("c_vy")), &ys, &labels, &[-1.0, 0.0, 1.0, 2.0, 3.0]);
        rate_table("by brake at first contact (0/1)", &pick(g("c_brake")), &ys, &labels, &[0.5]);
        rate_table("by steering at first contact (-1 full left)", &pick(g("c_steer")), &ys, &labels, &[-0.95, -0.8, -0.5, 0.0]);
        let names = ["angle", "approach", "kmh", "x", "air_wheels", "vy", "brake", "steer", "dangle"];
        let cols: Vec<Vec<f64>> = vec![pick(g("c_angle")), pick(g("c_approach")), pick(g("c_kmh")), pick(g("c_x")), air.clone(), pick(g("c_vy")), pick(g("c_brake")), pick(g("c_steer")), pick(g("c_dangle"))];
        let x: Vec<Vec<f64>> = (0..n).map(|i| cols.iter().map(|c| c[i]).collect()).collect();
        let idx: Vec<usize> = (0..n).collect();
        let ml = (min_leaf / 10).max(20);
        for (label, yy) in [("stuck >= 0.5 s", &stick), ("some release climbs", &climbable)] {
            println!("\nDECISION TREE for {label} from the first-contact state (depth {depth}, leaves >= {ml}):");
            let tree = grow(&x, yy, &idx, depth, ml);
            print_tree(&tree, &names, &mut Vec::new());
        }
    }
}

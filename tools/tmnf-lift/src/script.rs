//! TMInterface-format input scripts (the format ForeverTAS reads and writes),
//! parsed and laid on the simulation timeline exactly as ForeverTAS does
//! (src/mutations/input_event_formatter.cpp + input_event_utils.cpp).
#![allow(dead_code)]

use crate::fv::*;

pub const TICK_MS: i64 = 10;
const STEER_DEAD_ZONE: i64 = 655;

#[derive(Clone, Copy, Debug)]
pub struct Command {
    /// Race clock (the script's own time), 10 ms aligned.
    pub user_ms: i64,
    pub action: u8,
    pub kind: u8,
    pub sw: u8,
    pub analog: i32,
    pub line: usize,
}

fn parse_time(tok: &str) -> Option<i64> {
    if tok.is_empty() || tok.starts_with('-') || tok.starts_with('+') {
        return None;
    }
    let (whole, frac) = match tok.split_once('.') {
        Some((w, f)) => {
            if f.contains('.') || f.is_empty() || f.len() > 3 || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (w, Some(f))
        }
        None => (tok, None),
    };
    if whole.is_empty() {
        return None;
    }
    let mut seconds: i64 = 0;
    for (i, part) in whole.split(':').enumerate() {
        if i >= 3 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let c: i64 = part.parse().ok()?;
        if i > 0 && c >= 60 {
            return None;
        }
        seconds = seconds * 60 + c;
    }
    let mut ms: i64 = 0;
    if let Some(f) = frac {
        ms = f.parse().ok()?;
        for _ in f.len()..3 {
            ms *= 10;
        }
    }
    let t = seconds * 1000 + ms;
    if t % TICK_MS != 0 {
        return None;
    }
    Some(t)
}

fn switch_action(tok: &str) -> Option<u8> {
    match tok.to_ascii_lowercase().as_str() {
        "up" => Some(ACT_ACCELERATE),
        "down" => Some(ACT_BRAKE),
        "left" => Some(ACT_STEER_LEFT),
        "right" => Some(ACT_STEER_RIGHT),
        "enter" => Some(ACT_RESPAWN),
        _ => None,
    }
}

pub fn parse(text: &str) -> Result<Vec<Command>, String> {
    let mut out = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let mut line = raw.trim_end_matches('\r');
        let cut = [line.find('#'), line.find("//")].into_iter().flatten().min();
        if let Some(c) = cut {
            line = &line[..c];
        }
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.is_empty() {
            continue;
        }
        if toks.len() != 3 {
            return Err(format!("line {line_no}: expected '<time> <command> <value>'"));
        }
        let dash = toks[0].find('-').filter(|&d| d != 0);
        let (start, end) = match dash {
            Some(d) => (parse_time(&toks[0][..d]), Some(parse_time(&toks[0][d + 1..]))),
            None => (parse_time(toks[0]), None),
        };
        let start = start.ok_or_else(|| format!("line {line_no}: bad time '{}'", toks[0]))?;
        let end = match end {
            Some(Some(e)) if e > start => Some(e),
            Some(_) => return Err(format!("line {line_no}: bad range '{}'", toks[0])),
            None => None,
        };
        let verb = toks[1].to_ascii_lowercase();
        let mut cmd = Command { user_ms: start, action: ACT_UNMAPPED, kind: KIND_NONE, sw: SW_RELEASED, analog: 0, line: line_no };
        if verb == "steer" || verb == "gas" {
            let v: i64 = toks[2].parse().map_err(|_| format!("line {line_no}: analog value"))?;
            if !(-65536..=65536).contains(&v) {
                return Err(format!("line {line_no}: analog value out of range"));
            }
            cmd.action = if verb == "steer" { ACT_STEER } else { ACT_GAS };
            cmd.kind = KIND_ANALOG;
            cmd.analog = v as i32;
        } else if verb == "press" || verb == "rel" || verb == "release" {
            let a = switch_action(toks[2]).ok_or_else(|| format!("line {line_no}: switch must be up, down, left, right or enter"))?;
            let pressed = verb == "press";
            if a == ACT_RESPAWN && !pressed {
                return Err(format!("line {line_no}: enter only supports press"));
            }
            cmd.action = a;
            cmd.kind = KIND_SWITCH;
            cmd.sw = if pressed { SW_PRESSED } else { SW_RELEASED };
        } else {
            return Err(format!("line {line_no}: command must be press, rel, release, steer or gas"));
        }
        if end.is_some() && cmd.kind == KIND_SWITCH && (cmd.action == ACT_RESPAWN || cmd.sw != SW_PRESSED) {
            return Err(format!("line {line_no}: a range needs press, steer or gas"));
        }
        out.push(cmd);
        if let Some(e) = end {
            let mut undo = cmd;
            undo.user_ms = e;
            if undo.kind == KIND_SWITCH {
                undo.sw = SW_RELEASED;
            } else {
                undo.analog = 0;
            }
            out.push(undo);
        }
    }
    Ok(out)
}

/// The race-start origin (the RaceRunning event) of a canonical timeline.
pub fn origin_ms(canonical: &[Event]) -> i64 {
    canonical.iter().find(|e| e.action == ACT_RACE_RUNNING).map(|e| e.time_ms as i64).unwrap_or(0)
}

/// Simulation time of a race-clock (script) time.
pub fn sim_time(origin: i64, user_ms: i64) -> i32 {
    (origin + TICK_MS + user_ms) as i32
}

/// Script commands laid over the scenario's canonical (structural) events,
/// keyboard steering folded into analog steering, as ForeverTAS simulates.
pub fn build_events(canonical: &[Event], cmds: &[Command]) -> Vec<Event> {
    let origin = origin_ms(canonical);
    let mut mat: Vec<Event> = cmds
        .iter()
        .map(|c| Event { time_ms: sim_time(origin, c.user_ms), action: c.action, kind: c.kind, sw: c.sw, pad: 0, analog: c.analog })
        .collect();
    mat.sort_by_key(|e| e.time_ms);
    let mut controls: Vec<Event> = Vec::with_capacity(mat.len());
    let mut group_start = 0usize;
    for ev in mat {
        if controls.last().map(|l| l.time_ms != ev.time_ms).unwrap_or(true) {
            group_start = controls.len();
        }
        if let Some(d) = controls[group_start..].iter_mut().find(|x| x.time_ms == ev.time_ms && x.action == ev.action) {
            *d = ev;
        } else {
            controls.push(ev);
        }
    }
    let mut events: Vec<Event> = canonical.iter().copied().filter(|e| (e.time_ms as i64) < origin || e.is_structural()).collect();
    events.extend(controls);
    events.sort_by_key(|e| e.time_ms);
    keyboard_to_analog(&mut events);
    events
}

/// ForeverTAS's ConvertKeyboardSteeringToAnalog.
pub fn keyboard_to_analog(events: &mut Vec<Event>) {
    events.sort_by_key(|e| e.time_ms);
    let (mut left, mut right) = (false, false);
    let (mut left_t, mut right_t, mut analog_t) = (0i32, 0i32, 0i32);
    let mut analog: i32 = 0;
    let mut out = Vec::with_capacity(events.len());
    let mut first = 0usize;
    while first < events.len() {
        let mut last = first + 1;
        while last < events.len() && events[last].time_ms == events[first].time_ms {
            last += 1;
        }
        let mut changed = false;
        for e in &events[first..last] {
            if e.action == ACT_STEER && e.kind == KIND_ANALOG && (-65536..=65536).contains(&e.analog) {
                analog = e.analog;
                analog_t = e.time_ms;
                changed = true;
            } else if e.action == ACT_STEER_LEFT && e.kind == KIND_SWITCH {
                left = e.sw != SW_RELEASED;
                left_t = e.time_ms;
                changed = true;
            } else if e.action == ACT_STEER_RIGHT && e.kind == KIND_SWITCH {
                right = e.sw != SW_RELEASED;
                right_t = e.time_ms;
                changed = true;
            } else {
                out.push(*e);
            }
        }
        if changed {
            let digital_t = left_t.max(right_t);
            let mag = (analog as i64).abs();
            let analog_wins = analog_t > digital_t || (analog_t == digital_t && !left && !right && mag > STEER_DEAD_ZONE);
            let eff = if analog_wins {
                analog
            } else if left {
                -STEER_FULL
            } else if right {
                STEER_FULL
            } else {
                0
            };
            out.push(Event::steer(events[first].time_ms, eff));
        }
        first = last;
    }
    *events = out;
}

pub fn fmt_time(user_ms: i64) -> String {
    let h = user_ms.max(0) / 10;
    format!("{}.{:02}", h / 100, h % 100)
}

/// Engine events back to a script (race clock), e.g. a replay's inputs.
pub fn format_events(events: &[Event], origin: i64) -> String {
    let mut s = String::new();
    for e in events {
        if e.is_structural() {
            continue;
        }
        let raw_user = e.time_ms as i64 - origin - TICK_MS;
        // a key held before the race starts (e.g. respawn pressed on the countdown) is not a race input
        if raw_user < 0 && e.action == ACT_RESPAWN {
            continue;
        }
        let user = raw_user.max(0);
        let t = fmt_time(((user + TICK_MS - 1) / TICK_MS) * TICK_MS);
        let cmd = match (e.action, e.kind) {
            (ACT_STEER, KIND_ANALOG) => format!("steer {}", e.analog),
            (ACT_GAS, KIND_ANALOG) => format!("gas {}", e.analog),
            (a, KIND_SWITCH) => {
                let name = match a {
                    ACT_ACCELERATE => "up",
                    ACT_BRAKE => "down",
                    ACT_STEER_LEFT => "left",
                    ACT_STEER_RIGHT => "right",
                    ACT_RESPAWN if e.sw != SW_RELEASED => "enter",
                    ACT_RESPAWN => continue,
                    _ => continue,
                };
                format!("{} {}", if e.sw != SW_RELEASED { "press" } else { "rel" }, name)
            }
            _ => continue,
        };
        s.push_str(&format!("{t} {cmd}\n"));
    }
    s
}

/// A keyboard tape: one entry per 10 ms tick of race clock from `start_ms`:
/// (accelerate, brake, steer -1/0/+1). Keyboard steering = full lock.
#[derive(Clone, Debug, Default)]
pub struct KeyTape {
    pub start_ms: i64,
    pub ticks: Vec<(bool, bool, i8)>,
}

impl KeyTape {
    /// Script lines (press/rel) for this tape, starting from `prev` key state.
    pub fn to_script(&self, prev: (bool, bool, i8)) -> String {
        let mut s = String::new();
        let (mut a, mut b, mut st) = prev;
        for (i, &(na, nb, ns)) in self.ticks.iter().enumerate() {
            let t = fmt_time(self.start_ms + i as i64 * TICK_MS);
            if na != a {
                s.push_str(&format!("{t} {} up\n", if na { "press" } else { "rel" }));
            }
            if nb != b {
                s.push_str(&format!("{t} {} down\n", if nb { "press" } else { "rel" }));
            }
            if ns != st {
                if st == -1 {
                    s.push_str(&format!("{t} rel left\n"));
                }
                if st == 1 {
                    s.push_str(&format!("{t} rel right\n"));
                }
                if ns == -1 {
                    s.push_str(&format!("{t} press left\n"));
                }
                if ns == 1 {
                    s.push_str(&format!("{t} press right\n"));
                }
            }
            a = na;
            b = nb;
            st = ns;
        }
        s
    }

    /// Engine events for this tape (analog steering at full lock), given the key
    /// state in force before it.
    pub fn to_events(&self, origin: i64, prev: (bool, bool, i8)) -> Vec<Event> {
        let mut v = Vec::new();
        let (mut a, mut b, mut st) = prev;
        for (i, &(na, nb, ns)) in self.ticks.iter().enumerate() {
            let t = sim_time(origin, self.start_ms + i as i64 * TICK_MS);
            if na != a {
                v.push(Event::switch(t, ACT_ACCELERATE, na));
            }
            if nb != b {
                v.push(Event::switch(t, ACT_BRAKE, nb));
            }
            if ns != st {
                v.push(Event::steer(t, ns as i32 * STEER_FULL));
            }
            a = na;
            b = nb;
            st = ns;
        }
        v
    }
}

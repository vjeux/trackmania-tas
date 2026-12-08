//! The wall-climb coach: the same per-tick logic as the TMInterface plugin
//! (`tmnf-2251-a07-race/overlay/WallClimbCoach.as`), run on simulated attempts
//! to check that its verdict names a real reason when a climb fails and stays
//! quiet when it works. Thresholds come from `study`.
use crate::bench::*;
use crate::fv::*;
use crate::study::wall_angle;

pub const CONTACT_MIN: f32 = 52.0;
pub const CONTACT_MAX: f32 = 62.0;
pub const RISE_MIN: f32 = 2.0;
pub const SLOW_KMH: f32 = 100.0;
pub const FAST_KMH: f32 = 105.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct Snap {
    pub t: i64,
    pub angle: f32,
    pub kmh: f32,
    pub vy: f32,
    pub y: f32,
    pub others_down: u32,
    pub brake: bool,
    pub fl_slip: bool,
}

fn snap(s: &State, t: i64) -> Snap {
    Snap {
        t,
        angle: wall_angle(s),
        kmh: s.speed_kmh(),
        vy: s.vel[1],
        y: s.pos[1],
        others_down: s.wheel_contact[1] as u32 + s.wheel_contact[2] as u32 + s.wheel_contact[3] as u32,
        brake: s.brake > 0.5,
        fl_slip: s.wheel_sliding[0] != 0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Phase {
    #[default]
    Approach,
    Slide,
    Climb,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Verdict {
    NoContact,
    TooShallow,
    TooSteep,
    Airborne,
    NoBrake,
    DidNotStick,
    NoRelease,
    ReleasedSlipping,
    ReleasedTouching,
    ReleasedNotRising,
    AngleSpeedMismatch,
    Steered,
    DriftedOut,
    RanOutOfSpeed,
    SlippedInClimb,
    TopNoOver,
    Over,
    Unexplained,
}

impl Verdict {
    pub fn name(&self) -> &'static str {
        match self {
            Verdict::NoContact => "never touched the wall with the front-left wheel",
            Verdict::TooShallow => "hit the wall too shallow (needs 52+ deg)",
            Verdict::TooSteep => "hit the wall too steep (over 62 deg)",
            Verdict::Airborne => "airborne at the impact",
            Verdict::NoBrake => "not braking at the impact",
            Verdict::DidNotStick => "the wheel did not stay on the wall",
            Verdict::NoRelease => "never let go of the brake on the wall",
            Verdict::ReleasedSlipping => "let go while the front-left wheel was slipping",
            Verdict::ReleasedTouching => "let go with other wheels still touching",
            Verdict::ReleasedNotRising => "let go before the car was rising (needs 2+ m/s up)",
            Verdict::AngleSpeedMismatch => "angle did not match speed at the release (slow: 55-60, fast: 45-50)",
            Verdict::Steered => "steered during the climb",
            Verdict::DriftedOut => "drifted out of the 45 deg limit during the climb",
            Verdict::RanOutOfSpeed => "the climb ran out of speed (the wheel left the wall, angle fine)",
            Verdict::SlippedInClimb => "the front-left wheel lost grip during the climb",
            Verdict::TopNoOver => "reached the top but did not get over",
            Verdict::Over => "over the wall",
            Verdict::Unexplained => "no rule broken (unexplained)",
        }
    }
}

#[derive(Default, Clone, Debug)]
pub struct Coach {
    pub phase: Phase,
    pub contact: Option<Snap>,
    pub release: Option<Snap>,
    pub stuck_ticks: u32,
    pub braked_on_wall: bool,
    prev_brake: bool,
    off_wall_ticks: u32,
    pub max_y: f32,
    pub kmh_at_max: f32,
    pub steered: bool,
    pub lost_wall_y: Option<f32>,
    pub lost_wall_angle: f32,
    last_angle: f32,
    pub over: bool,
    pub slipped_in_climb: bool,
    pub analog_trim: bool,
}

pub fn fl_on_wall(s: &State) -> bool {
    let fl = crate::wheel_world(s, 0);
    s.wheel_contact[0] != 0 && fl[2] < WALL_Z + WHEEL_R + 0.05 && fl[2] > WALL_Z - 0.3 && fl[0] > 288.0 && fl[0] < FIN_X1 && fl[1] < WALL_TOP + 0.5
}

impl Coach {
    pub fn step(&mut self, s: &State, t: i64) {
        if self.phase == Phase::Done {
            return;
        }
        let on = fl_on_wall(s);
        let brake = s.brake > 0.5;
        if s.pos[2] < 479.0 && s.pos[1] > 76.0 && s.pos[0] > FIN_X0 && s.pos[0] < FIN_X1 {
            self.over = true;
            self.phase = Phase::Done;
            return;
        }
        if self.phase != Phase::Approach && s.pos[2] > 480.5 && s.pos[1] > self.max_y {
            self.max_y = s.pos[1];
            self.kmh_at_max = s.speed_kmh();
        }
        match self.phase {
            Phase::Approach => {
                if on {
                    self.contact = Some(snap(s, t));
                    self.phase = Phase::Slide;
                    self.max_y = s.pos[1];
                }
            }
            Phase::Slide => {
                if on {
                    self.off_wall_ticks = 0;
                    if s.wheel_contact[1] == 0 && s.wheel_contact[2] == 0 && s.wheel_contact[3] == 0 {
                        self.stuck_ticks += 1;
                    }
                    if brake {
                        self.braked_on_wall = true;
                    }
                    // the climb starts at the brake release, or on its own if the car rises without braking
                    let released = self.prev_brake && !brake;
                    let rising_unbraked = !self.braked_on_wall && s.vel[1] > 1.0;
                    if released || rising_unbraked {
                        self.release = Some(snap(s, t));
                        self.phase = Phase::Climb;
                    }
                } else {
                    self.off_wall_ticks += 1;
                    if self.off_wall_ticks > 30 {
                        self.phase = Phase::Done;
                    }
                }
            }
            Phase::Climb => {
                // braking again before the car rose: back to holding, the next let-go counts
                if on && brake && !self.prev_brake && self.max_y < 65.5 {
                    self.release = None;
                    self.phase = Phase::Slide;
                    self.steered = false;
                    self.analog_trim = false;
                    self.slipped_in_climb = false;
                    self.lost_wall_y = None;
                    self.off_wall_ticks = 0;
                    self.braked_on_wall = true;
                    self.prev_brake = brake;
                    return;
                }
                if on {
                    self.off_wall_ticks = 0;
                    self.last_angle = wall_angle(s);
                    if s.steering.abs() > 0.5 && s.pos[1] > 64.6 {
                        self.steered = true;
                    }
                    if s.steering.abs() > 0.02 && s.steering.abs() <= 0.5 {
                        self.analog_trim = true;
                    }
                    if s.wheel_sliding[0] != 0 && s.pos[1] < 79.0 {
                        self.slipped_in_climb = true;
                    }
                } else {
                    self.off_wall_ticks += 1;
                    if self.off_wall_ticks == 3 && self.lost_wall_y.is_none() && s.pos[1] < 79.5 {
                        self.lost_wall_y = Some(s.pos[1]);
                        self.lost_wall_angle = self.last_angle;
                    }
                    if self.off_wall_ticks > 60 && s.pos[1] < self.max_y - 1.0 {
                        self.phase = Phase::Done;
                    }
                }
                // never left the floor: the climb is over a second after the let-go
                if self.phase == Phase::Climb && self.release.map(|r| t - r.t > 1000).unwrap_or(false) && self.max_y < 65.5 {
                    self.phase = Phase::Done;
                }
            }
            Phase::Done => {}
        }
        self.prev_brake = brake;
    }

    /// Why the wheel left the wall below the top: the angle crossed the 45 deg limit, or not (the climb ran out of speed).
    fn lost_wall_verdict(&self) -> Verdict {
        if self.lost_wall_angle < 47.0 {
            Verdict::DriftedOut
        } else {
            Verdict::RanOutOfSpeed
        }
    }

    pub fn verdict(&self) -> Verdict {
        let Some(c) = self.contact else { return Verdict::NoContact };
        if self.over {
            return Verdict::Over;
        }
        if self.max_y >= 79.0 {
            return Verdict::TopNoOver;
        }
        if self.max_y >= 70.0 {
            // it climbed, then fell: what ended the climb
            return if self.steered { Verdict::Steered } else if self.slipped_in_climb { Verdict::SlippedInClimb } else if self.lost_wall_y.is_some() { self.lost_wall_verdict() } else { Verdict::Unexplained };
        }
        if c.angle < CONTACT_MIN {
            return Verdict::TooShallow;
        }
        if c.angle > CONTACT_MAX {
            return Verdict::TooSteep;
        }
        if c.others_down < 3 {
            return Verdict::Airborne;
        }
        if !c.brake {
            return Verdict::NoBrake;
        }
        let Some(r) = self.release else {
            return if self.stuck_ticks < 50 { Verdict::DidNotStick } else { Verdict::NoRelease };
        };
        if r.fl_slip {
            return Verdict::ReleasedSlipping;
        }
        if r.others_down > 0 {
            return Verdict::ReleasedTouching;
        }
        if r.vy < RISE_MIN && !self.analog_trim {
            return Verdict::ReleasedNotRising;
        }
        let slow_ok = (55.0..=60.5).contains(&r.angle);
        let fast_ok = (45.0..=50.5).contains(&r.angle);
        if (r.kmh < SLOW_KMH && !slow_ok) || (r.kmh >= FAST_KMH && !fast_ok) {
            return Verdict::AngleSpeedMismatch;
        }
        if self.steered {
            return Verdict::Steered;
        }
        if self.slipped_in_climb {
            return Verdict::SlippedInClimb;
        }
        if self.lost_wall_y.is_some() {
            return self.lost_wall_verdict();
        }
        Verdict::Unexplained
    }
}

impl Coach {
    /// The line the overlay shows after an attempt, with the numbers that broke the rule.
    pub fn message(&self) -> String {
        let v = self.verdict();
        let c = self.contact.unwrap_or_default();
        let r = self.release.unwrap_or_default();
        let t = |ms: i64| format!("{:.2}", ms as f64 / 1000.0);
        match v {
            Verdict::NoContact => v.name().to_string(),
            Verdict::TooShallow | Verdict::TooSteep => format!("{}: {:.1} deg at {} (best 53-60)", v.name(), c.angle, t(c.t)),
            Verdict::Airborne => format!("{}: {} of 4 wheels down at {}", v.name(), c.others_down + 1, t(c.t)),
            Verdict::NoBrake => format!("{} ({})", v.name(), t(c.t)),
            Verdict::DidNotStick => format!("{}: held alone {} ms", v.name(), self.stuck_ticks * 10),
            Verdict::NoRelease => v.name().to_string(),
            Verdict::ReleasedSlipping | Verdict::ReleasedTouching => format!("{} ({}, {} other wheels down)", v.name(), t(r.t), r.others_down),
            Verdict::ReleasedNotRising => format!("{}: {:.1} m/s at {}, height {:.2} m", v.name(), r.vy, t(r.t), r.y),
            Verdict::AngleSpeedMismatch => format!("{}: {:.1} deg at {:.0} km/h ({})", v.name(), r.angle, r.kmh, t(r.t)),
            Verdict::Steered | Verdict::SlippedInClimb => format!("{} (peak {:.1} m)", v.name(), self.max_y),
            Verdict::DriftedOut => format!("{}: lost the wall at {:.1} m, angle {:.1}", v.name(), self.lost_wall_y.unwrap_or(0.0), self.lost_wall_angle),
            Verdict::RanOutOfSpeed => format!("{}: left the wall at {:.1} m, angle {:.1}, peak {:.1} m", v.name(), self.lost_wall_y.unwrap_or(0.0), self.lost_wall_angle, self.max_y),
            Verdict::TopNoOver => format!("{}: {:.1} m at {:.0} km/h", v.name(), self.max_y, self.kmh_at_max),
            Verdict::Over => v.name().to_string(),
            Verdict::Unexplained => format!("{} (peak {:.1} m)", v.name(), self.max_y),
        }
    }
}

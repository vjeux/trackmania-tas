// Wall Climb Coach: a training overlay for the A07-Race wall climb
// ("wingardium leviosa") in TrackMania Nations/United Forever, as a
// TMInterface plugin.
//
// On top, one banner says the single thing to do now: turn in, hold the
// brake, GET READY, LET GO (green), hands off, and after the try what to fix.
// Below it, a checklist of the three steps, each criterion with its target
// range drawn as a meter (dim colours = the target zones, the lit block =
// you), live while that step happens and frozen once it is done:
//
//   1 HIT THE WALL         angle 53-60 deg, wheels down, brake on
//   2 HOLD BRAKE, LET GO   wall wheel gripping, other wheels up, rising,
//                          angle for your speed, speed
//   3 CLIMB, HANDS OFF     height to the 80 m top, angle above 45 deg, no steering
//
// The ranges come from 50,002 simulated attempts (tools/tmnf-lift `study`);
// the LET GO light from `cue-eval`: letting go within 0.3 s of it turning
// green climbed in 95 % of simulated keyboard tries. Summary in
// ../study/README.md and ./README.md.
//
// TMInterface runs are tool-assisted by TMInterface's own rules. This is a
// training aid: never drive record attempts with it loaded.

PluginInfo@ GetPluginInfo()
{
    auto info = PluginInfo();
    info.Name = "Wall Climb Coach (A07)";
    info.Author = "vjeux";
    info.Version = "0.2.0";
    info.Description = "A07-Race wall climb trainer: what to do now, and every step's targets as meters.";
    return info;
}

// A07-Race geometry: the climb wall's face is the plane z = 481.345 facing +z,
// from x 288 to 448, top at y 80. The finish area behind it spans x 416..448.
const float WALL_Z = 481.345f;
const float WALL_X0 = 288.0f;
const float WALL_X1 = 448.0f;
const float WALL_TOP = 80.0f;
const float FIN_X0 = 416.0f;
const float FIN_X1 = 448.0f;
const float WHEEL_R = 0.364f;
// Front-left wheel in the car frame (x left, y up, z forward).
const vec3 FL_OFFSET = vec3(0.863f, 0.352f, 1.782f);

// Rules (degrees, m/s, km/h), the same as tools/tmnf-lift/src/coach.rs.
const float CONTACT_MIN = 52.0f;
const float CONTACT_MAX = 62.0f;
const float RISE_MIN = 2.0f;
const float SLOW_KMH = 100.0f;
const float FAST_KMH = 105.0f;
// The LET GO light: everything else green and rising at least this fast.
const float RISE_READY_SLOW = 3.0f;
const float RISE_GO_SLOW = 5.0f;
const float RISE_READY_FAST = 5.0f;
const float RISE_GO_FAST = 7.0f;

const string DEG = "°";

const int PH_APPROACH = 0;
const int PH_SLIDE = 1;
const int PH_CLIMB = 2;
const int PH_DONE = 3;

const int V_NONE = 0;
const int V_SHALLOW = 1;
const int V_STEEP = 2;
const int V_AIRBORNE = 3;
const int V_NOBRAKE = 4;
const int V_NOSTICK = 5;
const int V_NORELEASE = 6;
const int V_REL_SLIP = 7;
const int V_REL_TOUCH = 8;
const int V_REL_NOTRISING = 9;
const int V_REL_ANGLE = 10;
const int V_STEERED = 11;
const int V_CLIMB_SLIP = 12;
const int V_DRIFT = 13;
const int V_TOP = 14;
const int V_OVER = 15;
const int V_UNEXPLAINED = 16;
const int V_SLOW = 17;

class Snap
{
    int t = 0;
    float angle = 0;
    float kmh = 0;
    float vy = 0;
    float y = 0;
    int othersDown = 0;
    bool brake = false;
    bool flSlip = false;
    bool onWall = false;
    bool fr = false;
    bool br = false;
    bool bl = false;
}

// Attempt state.
int g_phase = PH_APPROACH;
Snap@ g_contact = null;
Snap@ g_release = null;
Snap@ g_live = null;
Snap@ g_slideLast = null;
int g_stuckTicks = 0;
bool g_brakedOnWall = false;
bool g_prevBrake = false;
int g_offWallTicks = 0;
float g_maxY = 0;
float g_kmhAtMax = 0;
bool g_steered = false;
bool g_steeredLow = false;  // steered well below the top (at the top, steering is how you get over)
bool g_analogTrim = false;
bool g_slippedInClimb = false;
bool g_lostWall = false;
float g_lostWallY = 0;
float g_lostWallAngle = 0;
float g_lastAngle = 0;
float g_minClimbAngle = 90;
bool g_over = false;
int g_lastTime = -1;
bool g_verdictLogged = false;
bool g_inCorridor = false;

// Finished tries (verdict codes, oldest first) and the practice log.
array<int> g_tries;
string g_log = "";

// How TMInterface lays out the rotation matrix: 0 = its x/y/z fields are the
// car's axes, 1 = they are rows. Read from the first seconds of driving
// (the car's forward axis lines up with its velocity); 0 until then.
int g_axisMode = -1;
int g_votes0 = 0;
int g_votes1 = 0;

void Main()
{
    RegisterVariable("wall_climb_coach_show", true);
    RegisterVariable("wall_climb_coach_save_log", false);
    RegisterVariable("wall_climb_coach_x", 24.0);
    RegisterVariable("wall_climb_coach_y", 24.0);
    RegisterSettingsPage("Wall Climb Coach", RenderSettings);
    log("Wall Climb Coach loaded.");
}

void RenderSettings()
{
    UI::CheckboxVar("Show the Wall Climb Coach", "wall_climb_coach_show");
    UI::SliderFloatVar("Position x", "wall_climb_coach_x", 0.0f, 3600.0f, "%.0f");
    UI::SliderFloatVar("Position y", "wall_climb_coach_y", 0.0f, 2000.0f, "%.0f");
    UI::CheckboxVar("Keep a practice log (Scripts\\wall_climb_coach_log.txt)", "wall_climb_coach_save_log");
    UI::TextWrapped("For A07-Race (TMNF). Targets from simulated attempts; see the repo's tmnf-2251-a07-race/study/README.md.");
}

// ---------------------------------------------------------------- physics

vec3 AxisOf(const mat3&in r, int k)
{
    if (g_axisMode == 1) {
        if (k == 0) return vec3(r.x.x, r.y.x, r.z.x);
        if (k == 1) return vec3(r.x.y, r.y.y, r.z.y);
        return vec3(r.x.z, r.y.z, r.z.z);
    }
    if (k == 0) return r.x;
    if (k == 1) return r.y;
    return r.z;
}

vec3 LocalToWorld(const mat3&in r, const vec3&in v)
{
    return AxisOf(r, 0) * v.x + AxisOf(r, 1) * v.y + AxisOf(r, 2) * v.z;
}

float Dot(const vec3&in a, const vec3&in b)
{
    return a.x * b.x + a.y * b.y + a.z * b.z;
}

void LearnAxisMode(const mat3&in r, const vec3&in vel, int wheelsDown)
{
    if (g_axisMode >= 0 && (g_votes0 + g_votes1) >= 30) {
        return;
    }
    float speed = vel.Length();
    if (speed < 30.0f || wheelsDown < 4) {
        return;
    }
    vec3 v = vel / speed;
    float d0 = Dot(r.z, v);
    float d1 = Dot(vec3(r.x.z, r.y.z, r.z.z), v);
    if (d0 > 0.95f && d1 < 0.9f) g_votes0++;
    if (d1 > 0.95f && d0 < 0.9f) g_votes1++;
    if (g_votes0 + g_votes1 >= 30) {
        g_axisMode = g_votes1 > g_votes0 ? 1 : 0;
        log("Wall Climb Coach: rotation layout " + (g_axisMode == 0 ? "axes" : "rows"));
    }
}

void ResetAttempt()
{
    g_phase = PH_APPROACH;
    @g_contact = null;
    @g_release = null;
    @g_slideLast = null;
    g_stuckTicks = 0;
    g_brakedOnWall = false;
    g_prevBrake = false;
    g_offWallTicks = 0;
    g_maxY = 0;
    g_kmhAtMax = 0;
    g_steered = false;
    g_steeredLow = false;
    g_analogTrim = false;
    g_slippedInClimb = false;
    g_lostWall = false;
    g_lostWallY = 0;
    g_lostWallAngle = 0;
    g_lastAngle = 0;
    g_minClimbAngle = 90;
    g_over = false;
    g_verdictLogged = false;
}

void OnRunStep(SimulationManager@ simManager)
{
    int t = simManager.RaceTime;
    if (t < 0) {
        return;
    }
    if (t < g_lastTime) {
        FinishAttempt();
        ResetAttempt();
    }
    g_lastTime = t;

    const auto@ dyna = simManager.Dyna.CurrentState;
    mat3 rot = dyna.Location.Rotation;
    vec3 pos = dyna.Location.Position;
    vec3 vel = dyna.LinearSpeed;
    auto@ wheels = simManager.Wheels;
    bool flContact = wheels.FrontLeft.RTState.HasGroundContact;
    bool flSlip = wheels.FrontLeft.RTState.IsSliding;
    bool fr = wheels.FrontRight.RTState.HasGroundContact;
    bool br = wheels.BackRight.RTState.HasGroundContact;
    bool bl = wheels.BackLeft.RTState.HasGroundContact;
    int others = (fr ? 1 : 0) + (br ? 1 : 0) + (bl ? 1 : 0);
    LearnAxisMode(rot, vel, others + (flContact ? 1 : 0));

    vec3 ax = AxisOf(rot, 0);
    float angle = Math::ToDeg(Math::Acos(Math::Min(1.0f, Math::Abs(ax.z))));
    vec3 fl = pos + LocalToWorld(rot, FL_OFFSET);
    bool onWall = flContact && fl.z < WALL_Z + WHEEL_R + 0.05f && fl.z > WALL_Z - 0.3f
        && fl.x > WALL_X0 && fl.x < WALL_X1 && fl.y < WALL_TOP + 0.5f;
    float kmh = vel.Length() * 3.6f;
    bool brake = simManager.SceneVehicleCar.InputBrake > 0.5f;
    float steer = simManager.SceneVehicleCar.InputSteer;

    Snap@ s = Snap();
    s.t = t;
    s.angle = angle;
    s.kmh = kmh;
    s.vy = vel.y;
    s.y = pos.y;
    s.othersDown = others;
    s.brake = brake;
    s.flSlip = flSlip;
    s.onWall = onWall;
    s.fr = fr;
    s.br = br;
    s.bl = bl;
    @g_live = s;
    g_inCorridor = t > 9000 && pos.x > 285.0f && pos.x < 452.0f && pos.z > 480.0f && pos.z < 516.0f && pos.y < 82.0f;

    if (g_phase == PH_DONE) {
        return;
    }
    if (pos.z < 479.0f && pos.y > 76.0f && pos.x > FIN_X0 && pos.x < FIN_X1) {
        g_over = true;
        g_phase = PH_DONE;
        FinishAttempt();
        return;
    }
    if (g_phase != PH_APPROACH && pos.z > 480.5f && pos.y > g_maxY) {
        g_maxY = pos.y;
        g_kmhAtMax = kmh;
    }
    if (g_phase == PH_APPROACH) {
        if (onWall) {
            @g_contact = s;
            @g_slideLast = s;
            g_phase = PH_SLIDE;
            g_maxY = pos.y;
        }
    } else if (g_phase == PH_SLIDE) {
        if (onWall) {
            g_offWallTicks = 0;
            @g_slideLast = s;
            if (others == 0) g_stuckTicks++;
            if (brake) g_brakedOnWall = true;
            bool released = g_prevBrake && !brake;
            bool risingUnbraked = !g_brakedOnWall && vel.y > 1.0f;
            if (released || risingUnbraked) {
                @g_release = s;
                g_phase = PH_CLIMB;
            }
        } else {
            g_offWallTicks++;
            if (g_offWallTicks > 30) {
                g_phase = PH_DONE;
                FinishAttempt();
            }
        }
    } else if (g_phase == PH_CLIMB) {
        // braking again before the car rose: back to holding, the next let-go counts
        if (onWall && brake && !g_prevBrake && g_maxY < 65.5f) {
            @g_release = null;
            g_phase = PH_SLIDE;
            g_steered = false;
            g_steeredLow = false;
            g_analogTrim = false;
            g_slippedInClimb = false;
            g_lostWall = false;
            g_lostWallY = 0;
            g_lostWallAngle = 0;
            g_minClimbAngle = 90;
            g_offWallTicks = 0;
            g_brakedOnWall = true;
            g_prevBrake = brake;
            return;
        }
        if (onWall) {
            g_offWallTicks = 0;
            g_lastAngle = angle;
            if (angle < g_minClimbAngle) g_minClimbAngle = angle;
            if (Math::Abs(steer) > 0.5f && pos.y > 64.6f) g_steered = true;
            if (Math::Abs(steer) > 0.02f && Math::Abs(steer) <= 0.5f) g_analogTrim = true;
            if (flSlip && pos.y < 79.0f) g_slippedInClimb = true;
        } else {
            g_offWallTicks++;
            if (g_offWallTicks == 3 && !g_lostWall && pos.y < 79.5f) {
                g_lostWall = true;
                g_lostWallY = pos.y;
                g_lostWallAngle = g_lastAngle;
            }
            if (g_offWallTicks > 60 && pos.y < g_maxY - 1.0f) {
                g_phase = PH_DONE;
                FinishAttempt();
            }
        }
        // never left the floor: the climb is over a second after the let-go
        if (g_phase == PH_CLIMB && t - g_release.t > 1000 && g_maxY < 65.5f) {
            g_phase = PH_DONE;
            FinishAttempt();
        }
    }
    g_prevBrake = brake;
}

// ---------------------------------------------------------------- rules

bool InSlowBand(float a) { return a >= 55.0f && a <= 60.5f; }
bool InFastBand(float a) { return a >= 45.0f && a <= 50.5f; }

// The release rule: under 100 km/h the angle must be 55-60, from 105 km/h 45-50.
bool AngleSpeedOk(float a, float kmh)
{
    if (kmh < SLOW_KMH && !InSlowBand(a)) return false;
    if (kmh >= FAST_KMH && !InFastBand(a)) return false;
    return true;
}

string BandText(float kmh)
{
    if (kmh < SLOW_KMH) return "55-60" + DEG;
    if (kmh >= FAST_KMH) return "45-50" + DEG;
    return "45-50 or 55-60" + DEG;
}

float RiseGo(float kmh) { return kmh < 102.5f ? RISE_GO_SLOW : RISE_GO_FAST; }
float RiseReady(float kmh) { return kmh < 102.5f ? RISE_READY_SLOW : RISE_READY_FAST; }

bool ContactOk(Snap@ c)
{
    return ContactCode(c) == V_NONE;
}

// The first rule the hit broke, or V_NONE.
int ContactCode(Snap@ c)
{
    if (c.angle < CONTACT_MIN) return V_SHALLOW;
    if (c.angle > CONTACT_MAX) return V_STEEP;
    if (c.othersDown < 3) return V_AIRBORNE;
    if (!c.brake) return V_NOBRAKE;
    return V_NONE;
}

// The let-go rules (a climb can still happen when one is broken, but rarely).
bool ReleaseOk(Snap@ r)
{
    return !r.flSlip && r.othersDown == 0 && (r.vy >= RISE_MIN || g_analogTrim) && AngleSpeedOk(r.angle, r.kmh);
}

// Why the wheel left the wall below the top: the angle crossed the 45 deg limit,
// or not (the climb ran out of speed).
int LostWallCode()
{
    return g_lostWallAngle < 47.0f ? V_DRIFT : V_SLOW;
}

// The first rule the try broke, in the order they happen on the wall
// (tools/tmnf-lift/src/coach.rs, checked against it by plugin-check).
int VerdictCode()
{
    if (g_contact is null) return V_NONE;
    Snap@ c = g_contact;
    if (g_over) return V_OVER;
    if (g_maxY >= 79.0f) return V_TOP;
    if (g_maxY >= 70.0f) {
        if (g_steered) return V_STEERED;
        if (g_slippedInClimb) return V_CLIMB_SLIP;
        if (g_lostWall) return LostWallCode();
        return V_UNEXPLAINED;
    }
    if (c.angle < CONTACT_MIN) return V_SHALLOW;
    if (c.angle > CONTACT_MAX) return V_STEEP;
    if (c.othersDown < 3) return V_AIRBORNE;
    if (!c.brake) return V_NOBRAKE;
    if (g_release is null) return g_stuckTicks < 50 ? V_NOSTICK : V_NORELEASE;
    Snap@ r = g_release;
    if (r.flSlip) return V_REL_SLIP;
    if (r.othersDown > 0) return V_REL_TOUCH;
    if (r.vy < RISE_MIN && !g_analogTrim) return V_REL_NOTRISING;
    if (!AngleSpeedOk(r.angle, r.kmh)) return V_REL_ANGLE;
    if (g_steered) return V_STEERED;
    if (g_slippedInClimb) return V_CLIMB_SLIP;
    if (g_lostWall) return LostWallCode();
    return V_UNEXPLAINED;
}

string VerdictKey()
{
    int v = VerdictCode();
    if (v == V_NONE) return "NoContact";
    if (v == V_SHALLOW) return "TooShallow";
    if (v == V_STEEP) return "TooSteep";
    if (v == V_AIRBORNE) return "Airborne";
    if (v == V_NOBRAKE) return "NoBrake";
    if (v == V_NOSTICK) return "DidNotStick";
    if (v == V_NORELEASE) return "NoRelease";
    if (v == V_REL_SLIP) return "ReleasedSlipping";
    if (v == V_REL_TOUCH) return "ReleasedTouching";
    if (v == V_REL_NOTRISING) return "ReleasedNotRising";
    if (v == V_REL_ANGLE) return "AngleSpeedMismatch";
    if (v == V_STEERED) return "Steered";
    if (v == V_CLIMB_SLIP) return "SlippedInClimb";
    if (v == V_DRIFT) return "DriftedOut";
    if (v == V_SLOW) return "RanOutOfSpeed";
    if (v == V_TOP) return "TopNoOver";
    if (v == V_OVER) return "Over";
    return "Unexplained";
}

// Which step a verdict belongs to: 1 hit, 2 let go, 3 climb, 4 top/over.
int VerdictStep(int v)
{
    if (v >= V_SHALLOW && v <= V_NOBRAKE) return 1;
    if (v >= V_NOSTICK && v <= V_REL_ANGLE) return 2;
    if (v >= V_STEERED && v <= V_DRIFT) return 3;
    if (v == V_UNEXPLAINED || v == V_SLOW) return 3;
    return 4;
}

// ---------------------------------------------------------------- text

string F1(float v) { return Text::FormatFloat(v, "", 0, 1); }
string F0(float v) { return Text::FormatFloat(v, "", 0, 0); }
string T2(int ms) { return Text::FormatFloat(ms / 1000.0, "", 0, 2); }

// The banner: one headline (what to do), one line of detail (why, with numbers).
string g_head = "";
string g_detail = "";
int g_tone = 0;  // 0 neutral, 1 hold (amber), 2 ready (yellow), 3 go (green), 4 climbing (blue), 5 fail (red), 6 close (orange), 7 top (teal)

void Say(int tone, const string&in head, const string&in detail)
{
    g_tone = tone;
    g_head = head;
    g_detail = detail;
}

void VerdictBanner(int v)
{
    Snap@ c = g_contact;
    Snap@ r = g_release;
    if (v == V_OVER) { Say(3, "OVER THE WALL!", "let go at " + F0(r !is null ? r.kmh : 0.0f) + " km/h"); return; }
    if (v == V_TOP) { Say(7, "REACHED THE TOP, NOT OVER", "peak " + F1(g_maxY) + " m at " + F0(g_kmhAtMax) + " km/h: let go faster (igntuL: 121 km/h)"); return; }
    if (v == V_STEERED) { Say(5, "HANDS OFF WHILE CLIMBING", "steering broke the grip; climb ended at " + F1(g_maxY) + " m"); return; }
    if (v == V_CLIMB_SLIP) { Say(6, "THE WALL WHEEL LOST GRIP", "climb ended at " + F1(g_maxY) + " m"); return; }
    if (v == V_DRIFT) { Say(6, "THE ANGLE FELL UNDER 45" + DEG, "the wall let go at " + F1(g_lostWallY) + " m, angle " + F1(g_lostWallAngle) + DEG); return; }
    if (v == V_SLOW) { Say(6, "THE CLIMB RAN OUT OF SPEED", "the wall let go at " + F1(g_lostWallY) + " m, peak " + F1(g_maxY) + " m: let go at more speed"); return; }
    if (v == V_SHALLOW) { Say(5, "TURN IN MORE", "hit at " + F1(c.angle) + DEG + ", aim 53-60" + DEG); return; }
    if (v == V_STEEP) { Say(5, "TURN IN LESS", "hit at " + F1(c.angle) + DEG + ", aim 53-60" + DEG); return; }
    if (v == V_AIRBORNE) { Say(5, "LAND BEFORE THE WALL", (3 - c.othersDown) + " wheel" + (3 - c.othersDown > 1 ? "s were" : " was") + " in the air at the hit"); return; }
    if (v == V_NOBRAKE) { Say(5, "BRAKE AS YOU HIT", "the brake was off at the hit (" + T2(c.t) + ")"); return; }
    if (v == V_NOSTICK) { Say(5, "THE WHEEL DID NOT STICK", "it held the car alone for " + T2(g_stuckTicks * 10) + " s"); return; }
    if (v == V_NORELEASE) { Say(5, "LET GO OF THE BRAKE ON THE WALL", "you held it until the wheel came off"); return; }
    if (v == V_REL_SLIP) { Say(6, "LET GO LATER", "the wall wheel was still slipping at " + T2(r.t)); return; }
    if (v == V_REL_TOUCH) { Say(6, "LET GO LATER", r.othersDown + " wheel" + (r.othersDown > 1 ? "s were" : " was") + " still down at " + T2(r.t)); return; }
    if (v == V_REL_NOTRISING) { Say(6, "LET GO LATER", "rising only " + F1(r.vy) + " m/s at " + T2(r.t) + ", wait for " + F0(RiseGo(r.kmh))); return; }
    if (v == V_REL_ANGLE) { Say(6, "WRONG ANGLE FOR YOUR SPEED", F1(r.angle) + DEG + " at " + F0(r.kmh) + " km/h, needs " + BandText(r.kmh)); return; }
    Say(0, "NO RULE BROKEN", "peak " + F1(g_maxY) + " m");
}

// 0 = hold the brake, 1 = get ready (only the rising speed is short), 2 = let go now.
int Readiness(Snap@ s, string &out wait)
{
    array<string> missing;
    if (!s.onWall) missing.Add("the wall wheel is off the wall");
    if (s.flSlip) missing.Add("wall wheel slipping");
    if (s.othersDown > 0) missing.Add(s.othersDown + " wheel" + (s.othersDown > 1 ? "s" : "") + " still down");
    if (!AngleSpeedOk(s.angle, s.kmh)) missing.Add("angle " + F0(s.angle) + DEG + ", needs " + BandText(s.kmh));
    if (missing.Length == 0) {
        wait = "rising " + F1(s.vy) + " m/s";
        if (s.vy >= RiseGo(s.kmh)) return 2;
        if (s.vy >= RiseReady(s.kmh)) return 1;
    }
    if (s.vy < RiseReady(s.kmh)) missing.Add("not rising yet");
    wait = Text::Join(missing, "  /  ");
    return 0;
}

void MakeBanner()
{
    if (g_phase == PH_APPROACH) {
        if (g_inCorridor) {
            Say(0, "TURN INTO THE WALL", "hit it at 53-60" + DEG + ", wheels down, braking");
        } else {
            Say(0, "WALL CLIMB COACH", "the steps below light up at the wall after the checkpoint");
        }
        return;
    }
    if (g_phase != PH_DONE && !ContactOk(g_contact)) {
        VerdictBanner(ContactCode(g_contact));
        g_head = "RESTART: " + g_head;
        return;
    }
    if (g_phase == PH_SLIDE) {
        string wait;
        int r = Readiness(g_live, wait);
        if (r == 2) {
            Say(3, "LET GO OF THE BRAKE!", wait);
        } else if (r == 1) {
            Say(2, "GET READY...", wait + ", let go at " + F0(RiseGo(g_live.kmh)) + " (sooner climbs higher, fails more)");
        } else {
            Say(1, "HOLD THE BRAKE", "wait: " + wait);
        }
        return;
    }
    if (g_phase == PH_CLIMB) {
        if (g_steeredLow) {
            Say(5, "NO STEERING WHILE CLIMBING", "it breaks the grip");
        } else {
            Say(4, "HANDS OFF, CLIMBING", F1(g_live.y) + " m, the top is 80 m");
        }
        return;
    }
    VerdictBanner(VerdictCode());
}

void FinishAttempt()
{
    if (g_verdictLogged || g_contact is null) {
        return;
    }
    g_verdictLogged = true;
    int v = VerdictCode();
    g_tries.Add(v);
    if (GetVariableBool("wall_climb_coach_save_log")) {
        VerdictBanner(v);
        g_log += T2(g_contact.t) + "  " + g_head + ": " + g_detail + "\n";
        CommandList f;
        f.Content = g_log;
        f.Save("wall_climb_coach_log.txt");
    }
}

// ---------------------------------------------------------------- drawing

const vec4 C_TRACK = vec4(0.13f, 0.13f, 0.15f, 1.0f);
const vec4 C_RED = vec4(0.95f, 0.30f, 0.28f, 1.0f);
const vec4 C_RED_DIM = vec4(0.44f, 0.15f, 0.14f, 1.0f);
const vec4 C_YEL = vec4(1.00f, 0.80f, 0.22f, 1.0f);
const vec4 C_YEL_DIM = vec4(0.44f, 0.36f, 0.11f, 1.0f);
const vec4 C_GRN = vec4(0.30f, 0.90f, 0.45f, 1.0f);
const vec4 C_GRN_DIM = vec4(0.13f, 0.40f, 0.20f, 1.0f);
const vec4 C_BLU = vec4(0.40f, 0.65f, 1.00f, 1.0f);
const vec4 C_BLU_DIM = vec4(0.17f, 0.28f, 0.46f, 1.0f);
const vec4 C_WHITE = vec4(0.95f, 0.95f, 0.95f, 1.0f);
const vec4 C_DIM = vec4(0.50f, 0.50f, 0.53f, 1.0f);
const vec4 C_DARK = vec4(0.05f, 0.05f, 0.06f, 1.0f);

const int NSEG = 12;
const float SEG = 14.0f;
const float BANNER_W = 600.0f;

// Zones: 0 red, 1 yellow, 2 green, 3 blue (no target).
const int ZT_HIT = 0;
const int ZT_LETGO = 1;
const int ZT_RISE = 2;
const int ZT_SPEED = 3;
const int ZT_HEIGHT = 4;
const int ZT_CLIMB = 5;

int Zone(int zt, float v, float kmh)
{
    if (zt == ZT_HIT) {
        if (v >= 53.0f && v <= 60.0f) return 2;
        if (v >= CONTACT_MIN && v <= CONTACT_MAX) return 1;
        return 0;
    }
    if (zt == ZT_LETGO) {
        bool slow = kmh < FAST_KMH;
        bool fast = kmh >= SLOW_KMH;
        if ((slow && InSlowBand(v)) || (fast && InFastBand(v))) return 2;
        if ((slow && v >= 53.0f && v <= 62.5f) || (fast && v >= 43.0f && v <= 52.5f)) return 1;
        return 0;
    }
    if (zt == ZT_RISE) {
        if (v < RISE_MIN) return 0;
        if (v < RiseGo(kmh)) return 1;
        return 2;
    }
    if (zt == ZT_HEIGHT) {
        if (v < 70.0f) return 0;
        if (v < 79.0f) return 1;
        return 2;
    }
    if (zt == ZT_CLIMB) {
        if (v < 45.0f) return 0;
        if (v < 48.0f) return 1;
        return 2;
    }
    return 3;
}

vec4 ZoneColor(int z, bool lit)
{
    if (z == 0) return lit ? C_RED : C_RED_DIM;
    if (z == 1) return lit ? C_YEL : C_YEL_DIM;
    if (z == 2) return lit ? C_GRN : C_GRN_DIM;
    return lit ? C_BLU : C_BLU_DIM;
}

void Block(const string&in id, const vec4&in color, float w, float h)
{
    vec4 c = color;
    UI::PushStyleColor(UI::Col::Button, c);
    UI::PushStyleColor(UI::Col::ButtonHovered, c);
    UI::PushStyleColor(UI::Col::ButtonActive, c);
    UI::Button("##" + id, vec2(w, h));
    UI::PopStyleColor(3);
}

void Pill(const string&in id, const string&in label, const vec4&in bg, const vec4&in fg, float w)
{
    vec4 b = bg;
    vec4 f = fg;
    UI::PushStyleColor(UI::Col::Button, b);
    UI::PushStyleColor(UI::Col::ButtonHovered, b);
    UI::PushStyleColor(UI::Col::ButtonActive, b);
    UI::PushStyleColor(UI::Col::Text, f);
    UI::Button(label + "##" + id, vec2(w, 0));
    UI::PopStyleColor(4);
}

void CText(const string&in s, const vec4&in color)
{
    vec4 c = color;
    UI::PushStyleColor(UI::Col::Text, c);
    UI::Text(s);
    UI::PopStyleColor();
}

// A meter over [lo, hi]: dim blocks show the zones, lit blocks show the value
// (only its block, or every block up to it when `fill`).
void Meter(const string&in id, float lo, float hi, float value, bool has, bool fill, int zt, float kmh)
{
    int idx = int(Math::Floor((value - lo) / (hi - lo) * NSEG));
    if (idx < 0) idx = 0;
    if (idx > NSEG - 1) idx = NSEG - 1;
    int vz = Zone(zt, value, kmh);
    for (int i = 0; i < NSEG; i++) {
        int z = Zone(zt, lo + (i + 0.5f) * (hi - lo) / NSEG, kmh);
        vec4 c;
        if (!has) {
            vec4 d = ZoneColor(z, false);
            c = vec4(d.x * 0.5f, d.y * 0.5f, d.z * 0.5f, 1.0f);
        } else if (i == idx) {
            c = ZoneColor(vz, true);
        } else if (fill && i < idx) {
            c = ZoneColor(z, true);
        } else {
            c = ZoneColor(z, false);
        }
        if (i > 0) UI::SameLine();
        Block(id + i, c, SEG, SEG);
    }
}

// state: 0 off/not yet, 1 good (green), 2 bad (red)
void Lamp(const string&in id, int state)
{
    vec4 c = state == 1 ? C_GRN : (state == 2 ? C_RED : C_TRACK);
    Block(id, c, SEG, SEG);
}

vec4 ValueColor(int z, bool has)
{
    if (!has) return C_DIM;
    if (z == 0) return C_RED;
    if (z == 1) return C_YEL;
    if (z == 2) return C_GRN;
    return C_BLU;
}

void Cell(int col)
{
    UI::TableSetColumnIndex(col);
}

// step status: 0 not yet, 1 now, 2 ok, 3 fix, 4 skipped (an earlier step failed)
void StepRow(int n, const string&in title, int status)
{
    UI::TableNextRow();
    Cell(0);
    CText(n + "  " + title, status == 0 || status == 4 ? C_DIM : C_WHITE);
    Cell(1);
    if (status == 1) Pill("st" + n, "NOW", C_WHITE, C_DARK, 52);
    else if (status == 2) Pill("st" + n, "OK", C_GRN, C_DARK, 52);
    else if (status == 3) Pill("st" + n, "FIX", C_RED, C_WHITE, 52);
    else if (status == 5) Pill("st" + n, "RISKY", vec4(0.95f, 0.55f, 0.15f, 1.0f), C_DARK, 52);
    else UI::Text("");
}

void Label(const string&in s, bool has)
{
    Cell(0);
    CText("     " + s, has ? C_WHITE : C_DIM);
}

void MeterRow(const string&in id, const string&in label, float lo, float hi, float value, bool has, bool fill, int zt, float kmh, const string&in valueText, const string&in target)
{
    UI::TableNextRow();
    Label(label, has);
    Cell(1);
    Meter(id, lo, hi, value, has, fill, zt, kmh);
    Cell(2);
    CText(has ? valueText : "-", ValueColor(Zone(zt, value, kmh), has));
    Cell(3);
    CText(target, C_DIM);
}

void Render()
{
    if (!GetVariableBool("wall_climb_coach_show")) {
        return;
    }
    MakeBanner();
    int v = g_phase == PH_DONE ? VerdictCode() : V_NONE;
    int failStep = g_phase == PH_DONE ? VerdictStep(v) : 0;
    bool contactFailed = g_contact !is null && !ContactOk(g_contact);
    if (contactFailed) failStep = 1;

    UI::SetNextWindowPos(vec2(float(GetVariableDouble("wall_climb_coach_x")), float(GetVariableDouble("wall_climb_coach_y"))));
    int flags = UI::WindowFlags::NoTitleBar | UI::WindowFlags::NoResize | UI::WindowFlags::AlwaysAutoResize
        | UI::WindowFlags::NoScrollbar | UI::WindowFlags::NoCollapse | UI::WindowFlags::NoSavedSettings
        | UI::WindowFlags::NoFocusOnAppearing | UI::WindowFlags::NoInputs;
    // an opaque background so the game behind does not show through the text
    vec4 windowBg = vec4(0.05f, 0.06f, 0.07f, 0.94f);
    UI::PushStyleColor(UI::Col::WindowBg, windowBg);
    if (UI::Begin("Wall Climb Coach", flags)) {
        CText("WALL CLIMB COACH  /  A07", C_DIM);

        // the banner
        vec4 bg = vec4(0.20f, 0.24f, 0.32f, 1.0f);
        vec4 fg = C_WHITE;
        if (g_tone == 1) { bg = vec4(0.80f, 0.50f, 0.10f, 1.0f); fg = C_DARK; }
        if (g_tone == 2) { bg = C_YEL; fg = C_DARK; }
        if (g_tone == 3) { bg = C_GRN; fg = C_DARK; }
        if (g_tone == 4) { bg = vec4(0.20f, 0.45f, 0.85f, 1.0f); }
        if (g_tone == 5) { bg = vec4(0.80f, 0.20f, 0.20f, 1.0f); }
        if (g_tone == 6) { bg = vec4(0.95f, 0.55f, 0.15f, 1.0f); fg = C_DARK; }
        if (g_tone == 7) { bg = vec4(0.12f, 0.60f, 0.56f, 1.0f); }
        UI::PushStyleColor(UI::Col::Button, bg);
        UI::PushStyleColor(UI::Col::ButtonHovered, bg);
        UI::PushStyleColor(UI::Col::ButtonActive, bg);
        UI::PushStyleColor(UI::Col::Text, fg);
        UI::Button(g_head + "\n" + g_detail + "##banner", vec2(BANNER_W, 48));
        UI::PopStyleColor(4);

        if (UI::BeginTable("##steps", 4)) {
            // ---- 1 HIT THE WALL
            Snap@ h = g_contact;
            bool hLive = h is null && g_phase == PH_APPROACH && g_inCorridor && g_live !is null;
            if (hLive) @h = g_live;
            bool hHas = h !is null;
            int st1 = g_contact is null ? (hLive ? 1 : 0) : (ContactOk(g_contact) ? 2 : 3);
            StepRow(1, "HIT THE WALL", st1);
            MeterRow("ha", "Angle", 40.0f, 70.0f, hHas ? h.angle : 0.0f, hHas, false, ZT_HIT, 0.0f,
                hHas ? F1(h.angle) + DEG : "", "53-60" + DEG);
            UI::TableNextRow();
            Label("Wheels down", hHas);
            Cell(1);
            Lamp("hw1", hHas ? (h.fr ? 1 : 2) : 0); UI::SameLine();
            Lamp("hw2", hHas ? (h.br ? 1 : 2) : 0); UI::SameLine();
            Lamp("hw3", hHas ? (h.bl ? 1 : 2) : 0);
            Cell(2);
            CText(hHas ? h.othersDown + " of 3" : "-", hHas ? (h.othersDown == 3 ? C_GRN : C_RED) : C_DIM);
            Cell(3);
            CText("all down", C_DIM);
            UI::TableNextRow();
            Label("Brake", hHas);
            Cell(1);
            Lamp("hb", hHas ? (h.brake ? 1 : (hLive ? 0 : 2)) : 0);
            Cell(2);
            CText(hHas ? (h.brake ? "on" : "off") : "-", hHas ? (h.brake ? C_GRN : (hLive ? C_DIM : C_RED)) : C_DIM);
            Cell(3);
            CText("on at the hit", C_DIM);

            // ---- 2 HOLD THE BRAKE, LET GO
            Snap@ r = g_release;
            bool rLive = r is null && g_phase == PH_SLIDE && g_live !is null;
            if (rLive) @r = g_live;
            if (r is null && g_phase == PH_DONE) @r = g_slideLast;
            int st2 = 0;
            if (g_contact !is null) {
                if (contactFailed) st2 = 4;
                else if (g_phase == PH_SLIDE) st2 = 1;
                else if (g_release !is null) {
                    // a climb that worked counts, even with a rule bent (analog trim)
                    if (ReleaseOk(g_release) || g_maxY >= 70.0f) st2 = 2;
                    else st2 = g_phase == PH_DONE ? 3 : 5;
                }
                else if (g_phase == PH_DONE) st2 = 3;
            }
            bool rHas = r !is null && g_contact !is null && st2 != 4;
            StepRow(2, "HOLD BRAKE, LET GO", st2);
            UI::TableNextRow();
            Label("Wall wheel", rHas);
            Cell(1);
            Lamp("rw", rHas ? (!r.onWall ? 0 : (r.flSlip ? 2 : 1)) : 0);
            Cell(2);
            CText(rHas ? (!r.onWall ? "off the wall" : (r.flSlip ? "slipping" : "gripping")) : "-", rHas ? (r.onWall && !r.flSlip ? C_GRN : C_RED) : C_DIM);
            Cell(3);
            CText("gripping", C_DIM);
            UI::TableNextRow();
            Label("Wheels up", rHas);
            Cell(1);
            Lamp("ru1", rHas ? (r.fr ? 2 : 1) : 0); UI::SameLine();
            Lamp("ru2", rHas ? (r.br ? 2 : 1) : 0); UI::SameLine();
            Lamp("ru3", rHas ? (r.bl ? 2 : 1) : 0);
            Cell(2);
            CText(rHas ? (3 - r.othersDown) + " of 3" : "-", rHas ? (r.othersDown == 0 ? C_GRN : C_RED) : C_DIM);
            Cell(3);
            CText("all in the air", C_DIM);
            float rk = rHas ? r.kmh : 95.0f;
            MeterRow("rr", "Rising", 0.0f, 8.0f, rHas ? r.vy : 0.0f, rHas, true, ZT_RISE, rk,
                rHas ? F1(r.vy) + " m/s" : "", F0(RiseGo(rk)) + "+ m/s");
            MeterRow("ra", "Angle", 40.0f, 70.0f, rHas ? r.angle : 0.0f, rHas, false, ZT_LETGO, rk,
                rHas ? F1(r.angle) + DEG : "", rHas ? BandText(r.kmh) : "55-60" + DEG + " if slow");
            MeterRow("rs", "Speed", 60.0f, 140.0f, rHas ? r.kmh : 0.0f, rHas, true, ZT_SPEED, rk,
                rHas ? F0(r.kmh) + " km/h" : "", "faster = higher");

            // ---- 3 CLIMB, HANDS OFF
            bool cLive = g_phase == PH_CLIMB && !contactFailed;
            int st3 = 0;
            if (contactFailed) st3 = 4;
            else if (g_release !is null) {
                if (cLive) st3 = 1;
                else if (g_maxY >= 79.0f) st3 = 2;
                else if (failStep == 3) st3 = 3;
                else st3 = 4;
            } else if (g_phase == PH_DONE) st3 = 4;
            bool cHas = g_release !is null && st3 != 4;
            StepRow(3, "CLIMB, HANDS OFF", st3);
            float height = cLive ? g_live.y : g_maxY;
            MeterRow("ch", "Height", 64.0f, 82.0f, height, cHas, true, ZT_HEIGHT, 0.0f,
                F1(height) + " m", "80 = top");
            // live: the angle now; after: the lowest it got while the wheel held the wall
            float ca = cLive ? (g_live.onWall ? g_live.angle : g_lastAngle) : g_minClimbAngle;
            MeterRow("ca", cLive ? "Angle" : "Lowest angle", 40.0f, 70.0f, ca, cHas && ca > 0.0f && ca < 90.0f, false, ZT_CLIMB, 0.0f,
                F1(ca) + DEG, "above 45" + DEG);
            UI::TableNextRow();
            Label("Steering", cHas);
            Cell(1);
            Lamp("cs", cHas ? (g_steeredLow ? 2 : 1) : 0);
            Cell(2);
            CText(cHas ? (g_steeredLow ? "steered" : "none") : "-", cHas ? (g_steeredLow ? C_RED : C_GRN) : C_DIM);
            Cell(3);
            CText("none below 78 m", C_DIM);
            UI::EndTable();
        }

        // the last tries: the step each one failed at, TOP, or OVER
        if (g_tries.Length > 0) {
            UI::Separator();
            CText("Tries", C_DIM);
            uint first = 0;
            if (g_tries.Length > 14) first = g_tries.Length - 14;
            int tops = 0;
            int overs = 0;
            for (uint i = 0; i < g_tries.Length; i++) {
                if (g_tries[i] == V_TOP) tops++;
                if (g_tries[i] == V_OVER) overs++;
            }
            for (uint i = first; i < g_tries.Length; i++) {
                int tv = g_tries[i];
                int step = VerdictStep(tv);
                UI::SameLine();
                if (tv == V_OVER) Pill("t" + i, "OVER", C_GRN, C_DARK, 0);
                else if (tv == V_TOP) Pill("t" + i, "TOP", vec4(0.12f, 0.60f, 0.56f, 1.0f), C_WHITE, 0);
                else if (step == 1) Pill("t" + i, " 1 ", C_RED, C_WHITE, 0);
                else if (step == 2) Pill("t" + i, " 2 ", vec4(0.95f, 0.55f, 0.15f, 1.0f), C_DARK, 0);
                else Pill("t" + i, " 3 ", C_YEL, C_DARK, 0);
            }
            CText(g_tries.Length + " tries   " + tops + " reached the top   " + overs + " over", C_DIM);
        }
    }
    UI::End();
    UI::PopStyleColor();
}

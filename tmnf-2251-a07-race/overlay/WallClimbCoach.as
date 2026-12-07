// Wall Climb Coach: a training overlay for the A07-Race wall climb
// ("wingardium leviosa") in TrackMania Nations/United Forever, as a
// TMInterface plugin.
//
// Live, it shows what decides the climb:
//   - the car's wall angle (nose against the wall: 90 = straight in) next to
//     the engine's 45-degree limit and the target band;
//   - whether the front-left wheel is on the wall, and gripping or slipping;
//   - how many other wheels are still down;
//   - vertical speed and speed.
// After each attempt it names the first rule the attempt broke.
//
// The thresholds come from 50,002 simulated attempts (tools/tmnf-lift
// `study`, summary in ../study/README.md). The same logic, ported to Rust
// (tools/tmnf-lift/src/coach.rs, `coach-eval`), named a broken rule for every
// failed attempt in 10,000 simulated ones.
//
// TMInterface runs are tool-assisted by TMInterface's own rules. This is a
// training aid: never drive record attempts with it loaded.

PluginInfo@ GetPluginInfo()
{
    auto info = PluginInfo();
    info.Name = "Wall Climb Coach (A07)";
    info.Author = "vjeux";
    info.Version = "0.1.0";
    info.Description = "A07-Race wall climb trainer: live wall angle, front-left grip, and what went wrong after each attempt.";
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

// Thresholds (degrees, m/s, km/h).
const float CONTACT_MIN = 52.0f;
const float CONTACT_MAX = 62.0f;
const float RISE_MIN = 2.0f;
const float SLOW_KMH = 100.0f;
const float FAST_KMH = 105.0f;

const int PH_APPROACH = 0;
const int PH_SLIDE = 1;
const int PH_CLIMB = 2;
const int PH_DONE = 3;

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
}

// Attempt state.
int g_phase = PH_APPROACH;
Snap@ g_contact = null;
Snap@ g_release = null;
int g_stuckTicks = 0;
bool g_brakedOnWall = false;
bool g_prevBrake = false;
int g_offWallTicks = 0;
float g_maxY = 0;
float g_kmhAtMax = 0;
bool g_steered = false;
bool g_analogTrim = false;
bool g_slippedInClimb = false;
bool g_lostWall = false;
float g_lostWallY = 0;
float g_lostWallAngle = 0;
float g_lastAngle = 0;
bool g_over = false;
int g_lastTime = -1;
bool g_verdictLogged = false;

bool g_windowSized = false;

// Live readout.
float g_liveAngle = 0;
bool g_liveOnWall = false;
bool g_liveSlip = false;
int g_liveOthers = 0;
float g_liveVy = 0;
float g_liveKmh = 0;

// The last attempts' verdicts, and the practice log written when wall_climb_coach_save_log is on.
array<string> g_history;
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
    RegisterSettingsPage("Wall Climb Coach", RenderSettings);
    log("Wall Climb Coach loaded.");
}

void RenderSettings()
{
    UI::CheckboxVar("Show the Wall Climb Coach window", "wall_climb_coach_show");
    UI::CheckboxVar("Keep a practice log (Scripts\\wall_climb_coach_log.txt)", "wall_climb_coach_save_log");
    UI::TextWrapped("For A07-Race (TMNF). Thresholds from simulated attempts; see the repo's tmnf-2251-a07-race/study/README.md.");
}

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
    g_stuckTicks = 0;
    g_brakedOnWall = false;
    g_prevBrake = false;
    g_offWallTicks = 0;
    g_maxY = 0;
    g_kmhAtMax = 0;
    g_steered = false;
    g_analogTrim = false;
    g_slippedInClimb = false;
    g_lostWall = false;
    g_lostWallY = 0;
    g_lostWallAngle = 0;
    g_lastAngle = 0;
    g_over = false;
    g_verdictLogged = false;
}

Snap@ TakeSnap(int t, float angle, float kmh, const vec3&in vel, const vec3&in pos, int others, bool brake, bool flSlip)
{
    Snap@ s = Snap();
    s.t = t;
    s.angle = angle;
    s.kmh = kmh;
    s.vy = vel.y;
    s.y = pos.y;
    s.othersDown = others;
    s.brake = brake;
    s.flSlip = flSlip;
    return s;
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
    int others = (wheels.FrontRight.RTState.HasGroundContact ? 1 : 0)
        + (wheels.BackRight.RTState.HasGroundContact ? 1 : 0)
        + (wheels.BackLeft.RTState.HasGroundContact ? 1 : 0);
    LearnAxisMode(rot, vel, others + (flContact ? 1 : 0));

    vec3 ax = AxisOf(rot, 0);
    float angle = Math::ToDeg(Math::Acos(Math::Min(1.0f, Math::Abs(ax.z))));
    vec3 fl = pos + LocalToWorld(rot, FL_OFFSET);
    bool onWall = flContact && fl.z < WALL_Z + WHEEL_R + 0.05f && fl.z > WALL_Z - 0.3f
        && fl.x > WALL_X0 && fl.x < WALL_X1 && fl.y < WALL_TOP + 0.5f;
    float kmh = vel.Length() * 3.6f;
    bool brake = simManager.SceneVehicleCar.InputBrake > 0.5f;
    float steer = simManager.SceneVehicleCar.InputSteer;

    g_liveAngle = angle;
    g_liveOnWall = onWall;
    g_liveSlip = flSlip;
    g_liveOthers = others;
    g_liveVy = vel.y;
    g_liveKmh = kmh;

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
            @g_contact = TakeSnap(t, angle, kmh, vel, pos, others, brake, flSlip);
            g_phase = PH_SLIDE;
            g_maxY = pos.y;
        }
    } else if (g_phase == PH_SLIDE) {
        if (onWall) {
            g_offWallTicks = 0;
            if (others == 0) g_stuckTicks++;
            if (brake) g_brakedOnWall = true;
            bool released = g_prevBrake && !brake;
            bool risingUnbraked = !g_brakedOnWall && vel.y > 1.0f;
            if (released || risingUnbraked) {
                @g_release = TakeSnap(t, angle, kmh, vel, pos, others, brake, flSlip);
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
        if (onWall) {
            g_offWallTicks = 0;
            g_lastAngle = angle;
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
    }
    g_prevBrake = brake;
}

string F1(float v) { return Text::FormatFloat(v, "", 0, 1); }
string F0(float v) { return Text::FormatFloat(v, "", 0, 0); }
string T2(int ms) { return Text::FormatFloat(ms / 1000.0, "", 0, 2); }

// The first rule the attempt broke, in the order they happen on the wall.
string Verdict()
{
    if (g_contact is null) return "";
    Snap@ c = g_contact;
    if (g_over) return "Over the wall!";
    if (g_maxY >= 79.0f) return "Reached the top (" + F1(g_maxY) + " m) at " + F0(g_kmhAtMax) + " km/h but did not get over: start the climb faster (igntuL starts at 121 km/h and still has ~90 at the top).";
    if (g_maxY >= 70.0f) {
        if (g_steered) return "Climbed to " + F1(g_maxY) + " m, then steering broke the grip: no arrow keys while climbing.";
        if (g_slippedInClimb) return "Climbed to " + F1(g_maxY) + " m, then the front-left wheel lost grip.";
        if (g_lostWall) return "Climbed to " + F1(g_maxY) + " m, then the angle drifted under 45 deg (" + F1(g_lostWallAngle) + ") and the wall let go.";
        return "Climbed to " + F1(g_maxY) + " m.";
    }
    if (c.angle < CONTACT_MIN) return "Hit the wall at " + F1(c.angle) + " deg (" + T2(c.t) + "): too shallow, needs 52+, best 53-60.";
    if (c.angle > CONTACT_MAX) return "Hit the wall at " + F1(c.angle) + " deg (" + T2(c.t) + "): too steep, best 53-60.";
    if (c.othersDown < 3) return "Airborne at the impact: " + (c.othersDown + 1) + " of 4 wheels down. Land before the wall.";
    if (!c.brake) return "Not braking at the impact (" + T2(c.t) + "): hold brake as the front wheel hits.";
    if (g_release is null) {
        if (g_stuckTicks < 50) return "The wheel did not stay on the wall (held alone " + (g_stuckTicks * 10) + " ms).";
        return "Never let go of the brake on the wall.";
    }
    Snap@ r = g_release;
    if (r.flSlip) return "Let go of the brake at " + T2(r.t) + " while the front-left wheel was slipping: wait for it to grip.";
    if (r.othersDown > 0) return "Let go at " + T2(r.t) + " with " + r.othersDown + " other wheel(s) still down: wait until only the wall wheel touches.";
    if (r.vy < RISE_MIN && !g_analogTrim) return "Let go at " + T2(r.t) + " before the car was rising (" + F1(r.vy) + " m/s up; needs 2+, 4+ is safe).";
    bool slowOk = r.angle >= 55.0f && r.angle <= 60.5f;
    bool fastOk = r.angle >= 45.0f && r.angle <= 50.5f;
    if (r.kmh < SLOW_KMH && !slowOk) return "Let go at " + F0(r.kmh) + " km/h with the angle at " + F1(r.angle) + " deg: at this speed it needs 55-60.";
    if (r.kmh >= FAST_KMH && !fastOk) return "Let go at " + F0(r.kmh) + " km/h with the angle at " + F1(r.angle) + " deg: at this speed it needs 45-50.";
    if (g_steered) return "Steered during the climb: no arrow keys while climbing.";
    if (g_slippedInClimb) return "The front-left wheel lost grip during the climb.";
    if (g_lostWall) return "The angle drifted under 45 deg at " + F1(g_lostWallY) + " m and the wall let go.";
    return "No rule broken; peak " + F1(g_maxY) + " m.";
}

void FinishAttempt()
{
    if (g_verdictLogged || g_contact is null) {
        return;
    }
    g_verdictLogged = true;
    string v = Verdict();
    g_history.InsertAt(0, T2(g_contact.t) + "  " + v);
    if (g_history.Length > 8) {
        g_history.RemoveAt(8, g_history.Length - 8);
    }
    if (GetVariableBool("wall_climb_coach_save_log")) {
        g_log += T2(g_contact.t) + "  " + v + "\n";
        CommandList f;
        f.Content = g_log;
        f.Save("wall_climb_coach_log.txt");
    }
}

void ColoredText(const string&in s, const vec4&in color)
{
    vec4 c = color;
    UI::PushStyleColor(UI::Col::Text, c);
    UI::Text(s);
    UI::PopStyleColor();
}

void Render()
{
    if (!GetVariableBool("wall_climb_coach_show")) {
        return;
    }
    if (!g_windowSized) {
        UI::SetNextWindowSize(vec2(640, 330));
        g_windowSized = true;
    }
    if (UI::Begin("Wall Climb Coach")) {
        vec4 red = vec4(1.0f, 0.35f, 0.35f, 1.0f);
        vec4 yellow = vec4(1.0f, 0.85f, 0.3f, 1.0f);
        vec4 green = vec4(0.4f, 1.0f, 0.5f, 1.0f);
        vec4 angleColor = g_liveAngle < 45.0f ? red : (g_liveAngle < 52.0f || g_liveAngle > 62.0f ? yellow : green);
        ColoredText("Wall angle " + F1(g_liveAngle) + " deg   (wheel counts above 45; hit at 53-60)", angleColor);
        if (g_liveOnWall) {
            ColoredText(g_liveSlip ? "Front-left on the wall: SLIPPING" : "Front-left on the wall: gripping", g_liveSlip ? red : green);
        } else {
            UI::TextDimmed("Front-left off the wall");
        }
        UI::Text("Other wheels down: " + g_liveOthers + "   up " + F1(g_liveVy) + " m/s   " + F0(g_liveKmh) + " km/h");
        UI::Separator();
        if (g_contact !is null) {
            Snap@ c = g_contact;
            UI::Text("Impact " + T2(c.t) + ": " + F1(c.angle) + " deg, " + F0(c.kmh) + " km/h, " + (c.othersDown + 1) + " wheels down, brake " + (c.brake ? "on" : "off"));
        }
        if (g_release !is null) {
            Snap@ r = g_release;
            UI::Text("Release " + T2(r.t) + ": " + F1(r.angle) + " deg, " + F0(r.kmh) + " km/h, up " + F1(r.vy) + " m/s, " + (r.flSlip ? "slipping" : "gripping") + ", " + r.othersDown + " others down");
        }
        if (g_contact !is null && g_phase == PH_DONE) {
            UI::TextWrapped(Verdict());
        }
        if (g_history.Length > 0) {
            UI::Separator();
            UI::TextDimmed("Last attempts (impact time, verdict):");
            for (uint i = 0; i < g_history.Length; i++) {
                UI::TextWrapped(g_history[i]);
            }
        }
    }
    UI::End();
}

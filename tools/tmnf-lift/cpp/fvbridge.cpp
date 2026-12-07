// C ABI over ForeverValidator's experimental PhysicsSandbox (the TMNF/TMUF
// physics), so the Rust tool tmnf-lift can drive it. Marshalling only: no
// physics or float math happens here.
#include <forevervalidator/experimental/physics_sandbox.h>
#include <forevervalidator/native.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <optional>
#include <string>
#include <utility>
#include <vector>

namespace fv = forevervalidator;
namespace fvx = forevervalidator::experimental;

extern "C" {

struct FvbEvent {
    int32_t time_ms;
    uint8_t action;  // fvx::PhysicsSandboxInputAction
    uint8_t kind;    // fvx::PhysicsSandboxInputValueKind
    uint8_t sw;      // fvx::PhysicsSandboxSwitchState
    uint8_t pad;
    int32_t analog;
};

struct FvbState {
    uint64_t tick;
    uint64_t time_ms;
    float quat[4];  // x y z w
    float pos[3];
    float vel[3];
    float angvel[3];
    float local_speed[3];
    float signed_speed;
    float turbo;
    float rpm;
    float turning_rate;
    float accelerate;
    float brake;
    float steering;
    int32_t gear;
    int32_t finish_time_ms;  // -1 while unfinished
    uint32_t cps;
    uint32_t cps_total;
    uint32_t respawns;
    uint32_t cp_events;  // accepted checkpoint/finish events in the latest tick
    uint16_t wheel_surface[4];
    uint8_t wheel_contact[4];
    uint8_t wheel_has_surface[4];
    uint8_t wheel_sliding[4];
    uint8_t lateral_contact;
    uint8_t sliding;
    uint8_t free_wheeling;
    uint8_t race_completed;
};

struct FvbTriangle {
    float a[3];
    float b[3];
    float c[3];
    uint8_t material;
    uint8_t role;  // 0 world, 1 checkpoint, 2 finish, 3 start-finish
    uint16_t slot;
};

}  // extern "C"

struct FvbSim {
    std::optional<fvx::PhysicsSandbox> sandbox;
    std::optional<fvx::PhysicsSandboxState> initial;
    std::vector<fvx::PhysicsSandboxInputEvent> canonical;
    int64_t raceStartMs = 0;
};

struct FvbSnap {
    fvx::PhysicsSandboxState state;
};

namespace {

void SetError(char *err, size_t len, const std::string &message) {
    if (err == nullptr || len == 0) return;
    std::snprintf(err, len, "%s", message.c_str());
}

void Fill(const fvx::PhysicsSandboxStateView &v, FvbState *o) {
    if (o == nullptr) return;
    std::memset(o, 0, sizeof(*o));
    o->tick = v.tick;
    o->time_ms = v.timeMs;
    const fvx::PhysicsSandboxCarState &c = v.car;
    o->quat[0] = c.rotationX;
    o->quat[1] = c.rotationY;
    o->quat[2] = c.rotationZ;
    o->quat[3] = c.rotationW;
    o->pos[0] = c.position.x;
    o->pos[1] = c.position.y;
    o->pos[2] = c.position.z;
    o->vel[0] = c.linearSpeed.x;
    o->vel[1] = c.linearSpeed.y;
    o->vel[2] = c.linearSpeed.z;
    o->angvel[0] = c.angularSpeed.x;
    o->angvel[1] = c.angularSpeed.y;
    o->angvel[2] = c.angularSpeed.z;
    o->local_speed[0] = c.localSpeed.x;
    o->local_speed[1] = c.localSpeed.y;
    o->local_speed[2] = c.localSpeed.z;
    o->signed_speed = c.signedSpeed;
    o->turbo = c.turbo;
    o->rpm = c.rpm;
    o->turning_rate = c.turningRate;
    o->accelerate = v.accelerate;
    o->brake = v.brake;
    o->steering = v.steering;
    o->gear = c.gear;
    o->finish_time_ms = v.finishTimeMs ? static_cast<int32_t>(*v.finishTimeMs) : -1;
    o->cps = v.checkpointsCollected;
    o->cps_total = v.checkpointsTotal;
    o->respawns = v.respawnCount;
    o->cp_events = static_cast<uint32_t>(v.acceptedCheckpointEvents.size());
    for (int i = 0; i < 4; ++i) {
        o->wheel_surface[i] = c.wheelSurface[i];
        o->wheel_contact[i] = c.wheelContact[i] ? 1 : 0;
        o->wheel_has_surface[i] = c.wheelHasSurface[i] ? 1 : 0;
        o->wheel_sliding[i] = c.wheelSliding[i] ? 1 : 0;
    }
    o->lateral_contact = c.lateralContact ? 1 : 0;
    o->sliding = c.sliding ? 1 : 0;
    o->free_wheeling = c.freeWheeling ? 1 : 0;
    o->race_completed = v.raceCompleted ? 1 : 0;
}

fvx::PhysicsSandboxInputEvent ToEvent(const FvbEvent &e) {
    fvx::PhysicsSandboxInputEvent out;
    out.timeMs = e.time_ms;
    out.action = static_cast<fvx::PhysicsSandboxInputAction>(e.action);
    out.value.kind = static_cast<fvx::PhysicsSandboxInputValueKind>(e.kind);
    out.value.switchState = static_cast<fvx::PhysicsSandboxSwitchState>(e.sw);
    out.value.analog = e.analog;
    return out;
}

FvbEvent FromEvent(const fvx::PhysicsSandboxInputEvent &e) {
    FvbEvent out{};
    out.time_ms = e.timeMs;
    out.action = static_cast<uint8_t>(e.action);
    out.kind = static_cast<uint8_t>(e.value.kind);
    out.sw = static_cast<uint8_t>(e.value.switchState);
    out.analog = e.value.analog;
    return out;
}

}  // namespace

extern "C" {

// mode 0: a map or replay as a canonical-timeline scenario (horizon required).
// mode 1: a replay on its recorded timeline (to read its inputs).
FvbSim *fvb_open(const char *packs, const char *scenario, uint32_t horizonMs,
                 uint32_t backend, uint32_t mode, char *err, size_t errLen) {
    auto source = fv::OpenInstalledPackDirectory(packs);
    if (!source) {
        SetError(err, errLen, "opening Packs: " + source.Error().diagnostic);
        return nullptr;
    }
    const fv::ReplayIdentity identity{scenario};
    auto bytes = fv::ReadNativeReplayFile(scenario, identity);
    if (!bytes) {
        SetError(err, errLen, "reading scenario: " + bytes.Error().diagnostic);
        return nullptr;
    }
    fvx::PhysicsSandboxOptions options;
    options.backend = backend == 1u ? fv::SimulationBackend::OptimizedCpu
                                    : fv::SimulationBackend::Reference;
    options.tickDurationMs = 10u;
    if (mode == 0u) {
        options.timelineMode = fvx::PhysicsSandboxTimelineMode::Canonical;
        options.simulationHorizonMs = horizonMs;
    }
    auto created = fvx::CreatePhysicsSandbox(std::move(source).Value(), options);
    if (!created) {
        SetError(err, errLen, "creating sandbox: " + created.Error().diagnostic);
        return nullptr;
    }
    fvx::PhysicsSandbox &sb = created.Value();
    const fv::AssetBytes &data = bytes.Value();
    auto loaded = mode == 0u ? sb.LoadScenario({data.data(), data.size()}, identity)
                             : sb.LoadReplay({data.data(), data.size()}, identity);
    if (!loaded) {
        SetError(err, errLen, "loading: " + loaded.Error().diagnostic);
        return nullptr;
    }
    auto inputs = sb.ReadInputs();
    if (!inputs) {
        SetError(err, errLen, "reading inputs: " + inputs.Error().diagnostic);
        return nullptr;
    }
    auto initial = sb.CaptureState();
    if (!initial) {
        SetError(err, errLen, "capturing state: " + initial.Error().diagnostic);
        return nullptr;
    }
    auto *sim = new FvbSim();
    sim->canonical = std::move(inputs).Value();
    for (const auto &e : sim->canonical) {
        if (e.action == fvx::PhysicsSandboxInputAction::RaceRunning) {
            sim->raceStartMs = e.timeMs;
            break;
        }
    }
    sim->initial.emplace(std::move(initial).Value());
    sim->sandbox.emplace(std::move(created).Value());
    return sim;
}

FvbSim *fvb_clone(FvbSim *source, char *err, size_t errLen) {
    auto restored = source->sandbox->RestoreState(*source->initial);
    if (!restored) {
        SetError(err, errLen, "restoring source: " + restored.Error().diagnostic);
        return nullptr;
    }
    auto cloned = fvx::ClonePhysicsSandbox(*source->sandbox);
    if (!cloned) {
        SetError(err, errLen, "cloning: " + cloned.Error().diagnostic);
        return nullptr;
    }
    auto initial = cloned.Value().CaptureState();
    if (!initial) {
        SetError(err, errLen, "capturing clone state: " + initial.Error().diagnostic);
        return nullptr;
    }
    auto *sim = new FvbSim();
    sim->canonical = source->canonical;
    sim->raceStartMs = source->raceStartMs;
    sim->initial.emplace(std::move(initial).Value());
    sim->sandbox.emplace(std::move(cloned).Value());
    return sim;
}

void fvb_free(FvbSim *sim) { delete sim; }

int64_t fvb_race_start_ms(const FvbSim *sim) { return sim->raceStartMs; }

size_t fvb_canonical(const FvbSim *sim, FvbEvent *out, size_t cap) {
    for (size_t i = 0; i < sim->canonical.size() && i < cap; ++i) {
        out[i] = FromEvent(sim->canonical[i]);
    }
    return sim->canonical.size();
}

// The inputs the sandbox currently holds (a replay's own, in mode 1).
size_t fvb_read_inputs(const FvbSim *sim, FvbEvent *out, size_t cap) {
    auto inputs = sim->sandbox->ReadInputs();
    if (!inputs) return 0;
    const auto &v = inputs.Value();
    for (size_t i = 0; i < v.size() && i < cap; ++i) out[i] = FromEvent(v[i]);
    return v.size();
}

int fvb_reset(FvbSim *sim, FvbState *out, char *err, size_t errLen) {
    auto view = sim->sandbox->RestoreState(*sim->initial);
    if (!view) {
        SetError(err, errLen, "restore: " + view.Error().diagnostic);
        return -1;
    }
    Fill(view.Value(), out);
    return 0;
}

int fvb_set_inputs(FvbSim *sim, const FvbEvent *events, size_t n, char *err,
                   size_t errLen) {
    std::vector<fvx::PhysicsSandboxInputEvent> v;
    v.reserve(n);
    for (size_t i = 0; i < n; ++i) v.push_back(ToEvent(events[i]));
    auto r = sim->sandbox->ReplaceInputs(std::move(v));
    if (!r) {
        SetError(err, errLen, "replace inputs: " + r.Error().diagnostic);
        return -1;
    }
    return 0;
}

int fvb_step(FvbSim *sim, uint32_t ticks, FvbState *out, char *err, size_t errLen) {
    auto view = sim->sandbox->AdvanceTicks(ticks);
    if (!view) {
        SetError(err, errLen, "advance: " + view.Error().diagnostic);
        return -1;
    }
    Fill(view.Value(), out);
    return 0;
}

int fvb_read_state(const FvbSim *sim, FvbState *out) {
    auto view = sim->sandbox->ReadState();
    if (!view) return -1;
    Fill(view.Value(), out);
    return 0;
}

FvbSnap *fvb_capture(const FvbSim *sim) {
    auto st = sim->sandbox->CaptureState();
    if (!st) return nullptr;
    return new FvbSnap{std::move(st).Value()};
}

int fvb_restore(FvbSim *sim, const FvbSnap *snap, FvbState *out, char *err,
                size_t errLen) {
    auto view = sim->sandbox->RestoreState(snap->state);
    if (!view) {
        SetError(err, errLen, "restore snapshot: " + view.Error().diagnostic);
        return -1;
    }
    Fill(view.Value(), out);
    return 0;
}

void fvb_snap_free(FvbSnap *snap) { delete snap; }

// The static collision triangles, then the checkpoint/finish trigger surfaces.
size_t fvb_scene(const FvbSim *sim, FvbTriangle *out, size_t cap) {
    auto scene = sim->sandbox->ReadScene();
    if (!scene) return 0;
    const auto &s = scene.Value();
    size_t n = 0;
    auto put = [&](const fvx::PhysicsSandboxCollisionTriangle &t, uint8_t role,
                   uint16_t slot) {
        if (n < cap) {
            FvbTriangle &o = out[n];
            o.a[0] = t.a.x; o.a[1] = t.a.y; o.a[2] = t.a.z;
            o.b[0] = t.b.x; o.b[1] = t.b.y; o.b[2] = t.b.z;
            o.c[0] = t.c.x; o.c[1] = t.c.y; o.c[2] = t.c.z;
            o.material = t.material;
            o.role = role;
            o.slot = slot;
        }
        ++n;
    };
    for (const auto &t : s.collisionTriangles) put(t, 0, 0);
    for (const auto &trig : s.checkpointTriggers) {
        const uint8_t role = trig.role == fvx::PhysicsSandboxCheckpointTriggerRole::Checkpoint ? 1
                : trig.role == fvx::PhysicsSandboxCheckpointTriggerRole::Finish             ? 2
                                                                                           : 3;
        for (const auto &t : trig.triangles) put(t, role, static_cast<uint16_t>(trig.checkpointSlot));
    }
    return n;
}

// The car's collision ellipsoids at rest, car-local: 10 floats each
// (quat xyzw, position xyz, radii xyz).
size_t fvb_car_shapes(const FvbSim *sim, float *out, size_t cap) {
    auto scene = sim->sandbox->ReadScene();
    if (!scene) return 0;
    const auto &e = scene.Value().carEllipsoids;
    for (size_t i = 0; i < e.size() && i < cap; ++i) {
        float *o = out + 10 * i;
        o[0] = e[i].rotationX; o[1] = e[i].rotationY; o[2] = e[i].rotationZ; o[3] = e[i].rotationW;
        o[4] = e[i].position.x; o[5] = e[i].position.y; o[6] = e[i].position.z;
        o[7] = e[i].radii.x; o[8] = e[i].radii.y; o[9] = e[i].radii.z;
    }
    return e.size();
}

}  // extern "C"

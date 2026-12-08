// asbridge: hosts a TMInterface AngelScript plugin outside the game, with the
// parts of TMInterface's script API the Wall Climb Coach uses stubbed and fed
// from ForeverValidator states, so `tmnf-lift plugin-check` can compile the
// plugin and compare its verdicts with the Rust coach. Marshalling only.
//
// Registered API mirrors TMInterface's declarations (as.predefined): vec3,
// vec4, mat3, iso4, TM::HmsStateDyna/HmsDyna, TM::SceneVehicleCar,
// TM::SceneVehicleCar::SimulationWheel(+RealTimeState), SimulationWheels,
// SimulationManager, PluginInfo, UI::*, Math::*, Text::FormatFloat, log,
// RegisterVariable, GetVariableBool, RegisterSettingsPage.
#include <angelscript.h>
#include "scriptarray/scriptarray.h"
#include "scriptbuilder/scriptbuilder.h"
#include "scripthelper/scripthelper.h"
#include "scriptstdstring/scriptstdstring.h"

#include <cmath>
#include <cstdio>
#include <cstring>
#include <map>
#include <new>
#include <string>
#include <vector>

namespace {

struct Vec3 { float x, y, z; };
struct Vec4 { float x, y, z, w; };
struct Vec2 { float x, y; };
void Vec2Init2(float x, float y, void *m) { new (m) Vec2{x, y}; }
void Vec2Default(void *m) { new (m) Vec2{0, 0}; }
void UISetNextWindowSize(const Vec2 &) {}
struct Mat3 { Vec3 x, y, z; };
struct Iso4 { Mat3 Rotation; Vec3 Position; };
struct HmsStateDyna { Iso4 Location; Vec3 LinearSpeed; Vec3 AngularSpeed; };
struct HmsDyna { HmsStateDyna CurrentState; };
struct RealTimeState { bool HasGroundContact; bool IsSliding; };
struct SimWheel { RealTimeState RTState; Vec3 OffsetFromVehicle; };
struct SimWheels { SimWheel w[4]; };  // FrontLeft, FrontRight, BackRight, BackLeft
struct SceneVehicleCar { float InputGas, InputBrake, InputSteer; Vec3 CurrentLocalSpeed; };
struct SimManager { int RaceTime; HmsDyna dyna; SimWheels wheels; SceneVehicleCar car; };

struct CommandListStub { std::string content; };
void ClDefault(void *m) { new (m) CommandListStub(); }
void ClDestroy(CommandListStub *c) { c->~CommandListStub(); }
CommandListStub &ClAssign(const CommandListStub &o, CommandListStub *c) { c->content = o.content; return *c; }
std::string ClGetContent(CommandListStub *c) { return c->content; }
void ClSetContent(const std::string &s, CommandListStub *c) { c->content = s; }
std::string *g_saved = nullptr;
bool ClSave(const std::string &path, CommandListStub *c) { *g_saved += "[" + path + "]\n" + c->content; return true; }

struct PluginInfo {
    int refs = 1;
    std::string Name, Author, Version, Description;
    void AddRef() { ++refs; }
    void Release() { if (--refs == 0) delete this; }
};
PluginInfo *PluginInfoFactory() { return new PluginInfo(); }

std::vector<std::string> *g_ui = nullptr;
std::map<std::string, bool> *g_vars = nullptr;
std::map<std::string, double> *g_dvars = nullptr;
std::string *g_log = nullptr;

void Vec3Default(void *m) { new (m) Vec3{0, 0, 0}; }
void Vec3Init1(float v, void *m) { new (m) Vec3{v, v, v}; }
void Vec3Init3(float x, float y, float z, void *m) { new (m) Vec3{x, y, z}; }
void Vec3Copy(const Vec3 &o, void *m) { new (m) Vec3(o); }
Vec3 Vec3Add(const Vec3 &b, const Vec3 *a) { return {a->x + b.x, a->y + b.y, a->z + b.z}; }
Vec3 Vec3Sub(const Vec3 &b, const Vec3 *a) { return {a->x - b.x, a->y - b.y, a->z - b.z}; }
Vec3 Vec3MulF(const float &s, const Vec3 *a) { return {a->x * s, a->y * s, a->z * s}; }
Vec3 Vec3DivF(const float &s, const Vec3 *a) { return {a->x / s, a->y / s, a->z / s}; }
float Vec3Len(const Vec3 *a) { return std::sqrt(a->x * a->x + a->y * a->y + a->z * a->z); }
void Vec4Default(void *m) { new (m) Vec4{0, 0, 0, 0}; }
void Vec4Init4(float x, float y, float z, float w, void *m) { new (m) Vec4{x, y, z, w}; }
void Vec4Copy(const Vec4 &o, void *m) { new (m) Vec4(o); }
void Mat3Default(void *m) { new (m) Mat3{}; }
void Mat3Copy(const Mat3 &o, void *m) { new (m) Mat3(o); }
void Iso4Default(void *m) { new (m) Iso4{}; }
void Iso4Copy(const Iso4 &o, void *m) { new (m) Iso4(o); }

HmsDyna *GetDyna(SimManager *s) { return &s->dyna; }
SimWheels *GetWheels(SimManager *s) { return &s->wheels; }
SceneVehicleCar *GetCar(SimManager *s) { return &s->car; }
int GetRaceTime(SimManager *s) { return s->RaceTime; }
SimWheel *GetFL(SimWheels *w) { return &w->w[0]; }
SimWheel *GetFR(SimWheels *w) { return &w->w[1]; }
SimWheel *GetBR(SimWheels *w) { return &w->w[2]; }
SimWheel *GetBL(SimWheels *w) { return &w->w[3]; }

// ---- UI stand-ins: an ASCII picture of what the window would draw. Buttons
// without a visible label draw one character for their colour (G/g green,
// Y/y yellow, R/r red, B/b blue, W white, O orange, T teal, N neutral, . dark;
// capitals = bright); labelled buttons draw [C:label]; table rows are laid
// out in fixed-width columns.
struct UiPic {
    std::vector<std::string> *lines = nullptr;
    std::string cur;
    bool same = false;
    bool inTable = false;
    std::vector<std::string> cells;
    int col = 0;
    std::vector<std::pair<int, Vec4>> stack;
    Vec4 button{0.3f, 0.3f, 0.3f, 1}, text{1, 1, 1, 1};
};
UiPic *g_pic = nullptr;

char ColorChar(const Vec4 &c) {
    struct P { float r, g, b; char ch; };
    static const P pal[] = {
        {0.13f, 0.13f, 0.15f, '.'}, {0.95f, 0.30f, 0.28f, 'R'}, {0.30f, 0.11f, 0.11f, 'r'}, {0.80f, 0.20f, 0.20f, 'R'},
        {1.00f, 0.80f, 0.22f, 'Y'}, {0.30f, 0.25f, 0.08f, 'y'}, {0.30f, 0.90f, 0.45f, 'G'}, {0.09f, 0.27f, 0.13f, 'g'},
        {0.40f, 0.65f, 1.00f, 'B'}, {0.11f, 0.18f, 0.30f, 'b'}, {0.20f, 0.45f, 0.85f, 'B'}, {0.95f, 0.95f, 0.95f, 'W'},
        {0.95f, 0.55f, 0.15f, 'O'}, {0.80f, 0.50f, 0.10f, 'O'}, {0.12f, 0.60f, 0.56f, 'T'}, {0.20f, 0.24f, 0.32f, 'N'},
        {0.44f, 0.15f, 0.14f, 'r'}, {0.44f, 0.36f, 0.11f, 'y'}, {0.13f, 0.40f, 0.20f, 'g'}, {0.17f, 0.28f, 0.46f, 'b'},
        {0.22f, 0.07f, 0.07f, 'r'}, {0.22f, 0.18f, 0.05f, 'y'}, {0.06f, 0.20f, 0.10f, 'g'}, {0.08f, 0.14f, 0.23f, 'b'},
    };
    char best = '?';
    float bd = 1e9f;
    for (auto &p : pal) {
        float d = (p.r - c.x) * (p.r - c.x) + (p.g - c.y) * (p.g - c.y) + (p.b - c.z) * (p.b - c.z);
        if (d < bd) { bd = d; best = p.ch; }
    }
    // pending (dimmed) blocks draw as ':' so they read as "not yet"
    if (c.x < 0.20f && c.y < 0.20f && c.z < 0.20f && best != '.') best = ':';
    return best;
}

void PicFlushLine() {
    if (!g_pic->cur.empty()) g_pic->lines->push_back(g_pic->cur);
    g_pic->cur.clear();
}
void PicFlushRow() {
    if (!g_pic->inTable || g_pic->cells.empty()) return;
    static const size_t widths[] = {26, 20, 16, 26};
    std::string row;
    for (size_t i = 0; i < g_pic->cells.size(); ++i) {
        std::string c = g_pic->cells[i];
        size_t w = i < 4 ? widths[i] : 12;
        // count UTF-8 code points for padding
        size_t n = 0;
        for (unsigned char ch : c) if ((ch & 0xC0) != 0x80) ++n;
        row += c + (n < w ? std::string(w - n, ' ') : std::string(" "));
    }
    while (!row.empty() && row.back() == ' ') row.pop_back();
    g_pic->lines->push_back(row);
    g_pic->cells.clear();
}
void PicAdd(const std::string &s) {
    if (g_pic->inTable) {
        if (g_pic->cells.empty()) g_pic->cells.push_back("");
        std::string &c = g_pic->cells.back();
        if (!c.empty() && !g_pic->same) c += " ";
        c += s;
    } else {
        if (!g_pic->same) PicFlushLine();
        g_pic->cur += s;
    }
    g_pic->same = false;
}
std::string Visible(const std::string &label) {
    std::string v = label.substr(0, label.find("##"));
    for (auto &ch : v) if (ch == '\n') ch = '|';
    return v;
}

bool UIBegin(const std::string &t, int) { PicFlushLine(); g_pic->lines->push_back("== " + t + " =="); return true; }
void UIEnd() { PicFlushLine(); }
bool UIText(const std::string &t) { PicAdd(t); return false; }
bool UITextDimmed(const std::string &t) { PicAdd("(dim) " + t); return false; }
void UISeparator() { PicFlushLine(); g_pic->lines->push_back("------------------------------------------------"); }
bool UICheckboxVar(const std::string &, const std::string &) { return false; }
void UIPushStyleColor(int idx, const Vec4 &c) {
    g_pic->stack.push_back({idx, idx == 0 ? g_pic->text : g_pic->button});
    if (idx == 0) g_pic->text = c; else if (idx == 21) g_pic->button = c;
}
void UIPopStyleColor(int n) {
    for (int i = 0; i < n && !g_pic->stack.empty(); ++i) {
        auto p = g_pic->stack.back();
        g_pic->stack.pop_back();
        if (p.first == 0) g_pic->text = p.second; else if (p.first == 21) g_pic->button = p.second;
    }
}
bool UIButton(const std::string &label, const Vec2 &) {
    std::string v = Visible(label);
    char c = ColorChar(g_pic->button);
    if (v.empty()) PicAdd(std::string(1, c));
    else PicAdd(std::string("[") + c + ":" + v + "]");
    return false;
}
void UISameLine() { g_pic->same = true; }
void UIDummy(const Vec2 &) {}
bool UIBeginTable(const std::string &, int) { PicFlushLine(); g_pic->inTable = true; g_pic->cells.clear(); return true; }
void UITableNextRow() { PicFlushRow(); }
bool UITableSetColumnIndex(int i) {
    while ((int)g_pic->cells.size() < i + 1) g_pic->cells.push_back("");
    // the next item starts this cell
    g_pic->same = true;
    return true;
}
void UIEndTable() { PicFlushRow(); g_pic->inTable = false; }
void UISetNextWindowPos(const Vec2 &) {}
float UISliderFloatVar(const std::string &, const std::string &, float, float, const std::string &) { return 0; }
float MathToDeg(float r) { return r * 57.29577951308232f; }
float MathAcos(float v) { return std::acos(v); }
float MathMin(float a, float b) { return a < b ? a : b; }
float MathAbs(float v) { return std::fabs(v); }
std::string TextFormatFloat(double v, const std::string &, unsigned, unsigned prec) {
    char buf[64];
    std::snprintf(buf, sizeof buf, "%.*f", (int)prec, v);
    return buf;
}
void Log(const std::string &s) { *g_log += s + "\n"; }
bool RegisterVariableBool(const std::string &n, bool d) { if (!g_vars->count(n)) (*g_vars)[n] = d; return true; }
bool GetVariableBool(const std::string &n) { auto it = g_vars->find(n); return it != g_vars->end() && it->second; }
bool RegisterVariableDouble(const std::string &n, double d) { if (!g_dvars->count(n)) (*g_dvars)[n] = d; return true; }
double GetVariableDouble(const std::string &n) { auto it = g_dvars->find(n); return it != g_dvars->end() ? it->second : 0.0; }
std::string TextJoin(const CScriptArray &a, const std::string &sep) {
    std::string out;
    for (asUINT i = 0; i < a.GetSize(); ++i) { if (i) out += sep; out += *static_cast<const std::string *>(a.At(i)); }
    return out;
}
float MathFloor(float v) { return std::floor(v); }
void RegisterSettingsPage(const std::string &, asIScriptFunction *f) { if (f) f->Release(); }
void SetVariableBool(const std::string &n, bool v) { (*g_vars)[n] = v; }
void ExecuteCommandStub(const std::string &c) { *g_log += "command: " + c + "\n"; }

std::string *g_msgs = nullptr;
void MessageCallback(const asSMessageInfo *msg, void *) {
    const char *type = msg->type == asMSGTYPE_ERROR ? "ERR " : msg->type == asMSGTYPE_WARNING ? "WARN" : "INFO";
    char buf[1024];
    std::snprintf(buf, sizeof buf, "%s (%d, %d) %s: %s\n", msg->section, msg->row, msg->col, type, msg->message);
    *g_msgs += buf;
}

#define CHECK(x) do { int _r = (x); if (_r < 0) { char b[256]; std::snprintf(b, sizeof b, "register failed (%d): %s\n", _r, #x); *g_msgs += b; return false; } } while (0)

bool RegisterApi(asIScriptEngine *e) {
    // TMInterface declares `const vec4&inout` parameters, which needs unsafe references.
    e->SetEngineProperty(asEP_ALLOW_UNSAFE_REFERENCES, true);
    RegisterScriptArray(e, true);
    // TMInterface's array has Openplanet-style names on top of the standard add-on.
    CHECK(e->RegisterObjectMethod("array<T>", "void InsertAt(uint, const T&in)", asMETHODPR(CScriptArray, InsertAt, (asUINT, void *), void), asCALL_THISCALL));
    CHECK(e->RegisterObjectMethod("array<T>", "void RemoveAt(uint, uint count = 1)", asMETHOD(CScriptArray, RemoveRange), asCALL_THISCALL));
    CHECK(e->RegisterObjectMethod("array<T>", "uint get_Length() const property", asMETHOD(CScriptArray, GetSize), asCALL_THISCALL));
    CHECK(e->RegisterObjectMethod("array<T>", "void Add(const T&in)", asMETHOD(CScriptArray, InsertLast), asCALL_THISCALL));
    RegisterStdString(e);
    RegisterStdStringUtils(e);
    CHECK(e->RegisterObjectType("vec3", sizeof(Vec3), asOBJ_VALUE | asOBJ_POD | asOBJ_APP_CLASS_ALLFLOATS | asGetTypeTraits<Vec3>()));
    CHECK(e->RegisterObjectBehaviour("vec3", asBEHAVE_CONSTRUCT, "void f()", asFUNCTION(Vec3Default), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectBehaviour("vec3", asBEHAVE_CONSTRUCT, "void f(float)", asFUNCTION(Vec3Init1), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectBehaviour("vec3", asBEHAVE_CONSTRUCT, "void f(float, float, float)", asFUNCTION(Vec3Init3), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectBehaviour("vec3", asBEHAVE_CONSTRUCT, "void f(const vec3&in)", asFUNCTION(Vec3Copy), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("vec3", "vec3 opAdd(const vec3&in) const", asFUNCTION(Vec3Add), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("vec3", "vec3 opSub(const vec3&in) const", asFUNCTION(Vec3Sub), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("vec3", "vec3 opMul(const float&in) const", asFUNCTION(Vec3MulF), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("vec3", "vec3 opDiv(const float&in) const", asFUNCTION(Vec3DivF), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("vec3", "float Length() const", asFUNCTION(Vec3Len), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectProperty("vec3", "float x", asOFFSET(Vec3, x)));
    CHECK(e->RegisterObjectProperty("vec3", "float y", asOFFSET(Vec3, y)));
    CHECK(e->RegisterObjectProperty("vec3", "float z", asOFFSET(Vec3, z)));
    CHECK(e->RegisterObjectType("vec2", sizeof(Vec2), asOBJ_VALUE | asOBJ_POD | asOBJ_APP_CLASS_ALLFLOATS | asGetTypeTraits<Vec2>()));
    CHECK(e->RegisterObjectBehaviour("vec2", asBEHAVE_CONSTRUCT, "void f()", asFUNCTION(Vec2Default), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectBehaviour("vec2", asBEHAVE_CONSTRUCT, "void f(float, float)", asFUNCTION(Vec2Init2), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectProperty("vec2", "float x", asOFFSET(Vec2, x)));
    CHECK(e->RegisterObjectProperty("vec2", "float y", asOFFSET(Vec2, y)));
    CHECK(e->RegisterObjectType("vec4", sizeof(Vec4), asOBJ_VALUE | asOBJ_POD | asOBJ_APP_CLASS_ALLFLOATS | asGetTypeTraits<Vec4>()));
    CHECK(e->RegisterObjectBehaviour("vec4", asBEHAVE_CONSTRUCT, "void f()", asFUNCTION(Vec4Default), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectBehaviour("vec4", asBEHAVE_CONSTRUCT, "void f(float, float, float, float)", asFUNCTION(Vec4Init4), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectBehaviour("vec4", asBEHAVE_CONSTRUCT, "void f(const vec4&in)", asFUNCTION(Vec4Copy), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectProperty("vec4", "float x", asOFFSET(Vec4, x)));
    CHECK(e->RegisterObjectProperty("vec4", "float y", asOFFSET(Vec4, y)));
    CHECK(e->RegisterObjectProperty("vec4", "float z", asOFFSET(Vec4, z)));
    CHECK(e->RegisterObjectProperty("vec4", "float w", asOFFSET(Vec4, w)));
    CHECK(e->RegisterObjectType("mat3", sizeof(Mat3), asOBJ_VALUE | asOBJ_POD | asGetTypeTraits<Mat3>()));
    CHECK(e->RegisterObjectBehaviour("mat3", asBEHAVE_CONSTRUCT, "void f()", asFUNCTION(Mat3Default), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectBehaviour("mat3", asBEHAVE_CONSTRUCT, "void f(const mat3&in)", asFUNCTION(Mat3Copy), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectProperty("mat3", "vec3 x", asOFFSET(Mat3, x)));
    CHECK(e->RegisterObjectProperty("mat3", "vec3 y", asOFFSET(Mat3, y)));
    CHECK(e->RegisterObjectProperty("mat3", "vec3 z", asOFFSET(Mat3, z)));
    CHECK(e->RegisterObjectType("iso4", sizeof(Iso4), asOBJ_VALUE | asOBJ_POD | asGetTypeTraits<Iso4>()));
    CHECK(e->RegisterObjectBehaviour("iso4", asBEHAVE_CONSTRUCT, "void f()", asFUNCTION(Iso4Default), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectBehaviour("iso4", asBEHAVE_CONSTRUCT, "void f(const iso4&in)", asFUNCTION(Iso4Copy), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectProperty("iso4", "mat3 Rotation", asOFFSET(Iso4, Rotation)));
    CHECK(e->RegisterObjectProperty("iso4", "vec3 Position", asOFFSET(Iso4, Position)));

    CHECK(e->SetDefaultNamespace("TM"));
    CHECK(e->RegisterObjectType("HmsStateDyna", 0, asOBJ_REF | asOBJ_NOCOUNT));
    CHECK(e->RegisterObjectProperty("HmsStateDyna", "iso4 Location", asOFFSET(HmsStateDyna, Location)));
    CHECK(e->RegisterObjectProperty("HmsStateDyna", "vec3 LinearSpeed", asOFFSET(HmsStateDyna, LinearSpeed)));
    CHECK(e->RegisterObjectProperty("HmsStateDyna", "vec3 AngularSpeed", asOFFSET(HmsStateDyna, AngularSpeed)));
    CHECK(e->RegisterObjectType("HmsDyna", 0, asOBJ_REF | asOBJ_NOCOUNT));
    CHECK(e->RegisterObjectProperty("HmsDyna", "HmsStateDyna CurrentState", asOFFSET(HmsDyna, CurrentState)));
    CHECK(e->RegisterObjectType("SceneVehicleCar", 0, asOBJ_REF | asOBJ_NOCOUNT));
    CHECK(e->RegisterObjectProperty("SceneVehicleCar", "float InputGas", asOFFSET(SceneVehicleCar, InputGas)));
    CHECK(e->RegisterObjectProperty("SceneVehicleCar", "float InputBrake", asOFFSET(SceneVehicleCar, InputBrake)));
    CHECK(e->RegisterObjectProperty("SceneVehicleCar", "float InputSteer", asOFFSET(SceneVehicleCar, InputSteer)));
    CHECK(e->RegisterObjectProperty("SceneVehicleCar", "vec3 CurrentLocalSpeed", asOFFSET(SceneVehicleCar, CurrentLocalSpeed)));
    // TMInterface names this TM::SceneVehicleCar::SimulationWheel::RealTimeState; AngelScript cannot
    // register a namespace and a class of the same name from the outside, and the plugin never
    // names the type, so the stand-in lives under a plain name.
    CHECK(e->RegisterObjectType("WheelRealTimeState", 0, asOBJ_REF | asOBJ_NOCOUNT));
    CHECK(e->RegisterObjectProperty("WheelRealTimeState", "bool HasGroundContact", asOFFSET(RealTimeState, HasGroundContact)));
    CHECK(e->RegisterObjectProperty("WheelRealTimeState", "bool IsSliding", asOFFSET(RealTimeState, IsSliding)));
    CHECK(e->SetDefaultNamespace("TM::SceneVehicleCar"));
    CHECK(e->RegisterObjectType("SimulationWheel", 0, asOBJ_REF | asOBJ_NOCOUNT));
    CHECK(e->RegisterObjectProperty("SimulationWheel", "TM::WheelRealTimeState RTState", asOFFSET(SimWheel, RTState)));
    CHECK(e->RegisterObjectProperty("SimulationWheel", "vec3 OffsetFromVehicle", asOFFSET(SimWheel, OffsetFromVehicle)));
    CHECK(e->SetDefaultNamespace(""));
    CHECK(e->RegisterObjectType("SimulationWheels", 0, asOBJ_REF | asOBJ_NOCOUNT));
    CHECK(e->RegisterObjectMethod("SimulationWheels", "TM::SceneVehicleCar::SimulationWheel@ get_FrontLeft() property", asFUNCTION(GetFL), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("SimulationWheels", "TM::SceneVehicleCar::SimulationWheel@ get_FrontRight() property", asFUNCTION(GetFR), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("SimulationWheels", "TM::SceneVehicleCar::SimulationWheel@ get_BackRight() property", asFUNCTION(GetBR), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("SimulationWheels", "TM::SceneVehicleCar::SimulationWheel@ get_BackLeft() property", asFUNCTION(GetBL), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectType("SimulationManager", 0, asOBJ_REF | asOBJ_NOCOUNT));
    CHECK(e->RegisterObjectMethod("SimulationManager", "int get_RaceTime() property", asFUNCTION(GetRaceTime), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("SimulationManager", "TM::HmsDyna@ get_Dyna() property", asFUNCTION(GetDyna), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("SimulationManager", "SimulationWheels@ get_Wheels() property", asFUNCTION(GetWheels), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("SimulationManager", "TM::SceneVehicleCar@ get_SceneVehicleCar() property", asFUNCTION(GetCar), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectType("PluginInfo", 0, asOBJ_REF));
    CHECK(e->RegisterObjectBehaviour("PluginInfo", asBEHAVE_FACTORY, "PluginInfo@ f()", asFUNCTION(PluginInfoFactory), asCALL_CDECL));
    CHECK(e->RegisterObjectBehaviour("PluginInfo", asBEHAVE_ADDREF, "void f()", asMETHOD(PluginInfo, AddRef), asCALL_THISCALL));
    CHECK(e->RegisterObjectBehaviour("PluginInfo", asBEHAVE_RELEASE, "void f()", asMETHOD(PluginInfo, Release), asCALL_THISCALL));
    CHECK(e->RegisterObjectProperty("PluginInfo", "string Name", asOFFSET(PluginInfo, Name)));
    CHECK(e->RegisterObjectProperty("PluginInfo", "string Author", asOFFSET(PluginInfo, Author)));
    CHECK(e->RegisterObjectProperty("PluginInfo", "string Version", asOFFSET(PluginInfo, Version)));
    CHECK(e->RegisterObjectProperty("PluginInfo", "string Description", asOFFSET(PluginInfo, Description)));
    CHECK(e->RegisterObjectType("CommandList", sizeof(CommandListStub), asOBJ_VALUE | asOBJ_APP_CLASS_CDAK));
    CHECK(e->RegisterObjectBehaviour("CommandList", asBEHAVE_CONSTRUCT, "void f()", asFUNCTION(ClDefault), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectBehaviour("CommandList", asBEHAVE_DESTRUCT, "void f()", asFUNCTION(ClDestroy), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("CommandList", "CommandList &opAssign(const CommandList &in)", asFUNCTION(ClAssign), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("CommandList", "string get_Content() property", asFUNCTION(ClGetContent), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("CommandList", "void set_Content(const string&in) property", asFUNCTION(ClSetContent), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterObjectMethod("CommandList", "bool Save(const string&in)", asFUNCTION(ClSave), asCALL_CDECL_OBJLAST));
    CHECK(e->RegisterFuncdef("void RenderSettingsPage()"));
    CHECK(e->RegisterGlobalFunction("void log(const string&in)", asFUNCTION(Log), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool RegisterVariable(const string&in, bool)", asFUNCTION(RegisterVariableBool), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool GetVariableBool(const string&in)", asFUNCTION(GetVariableBool), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool RegisterVariable(const string&in, double)", asFUNCTION(RegisterVariableDouble), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("double GetVariableDouble(const string&in)", asFUNCTION(GetVariableDouble), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void SetVariable(const string&in, bool)", asFUNCTION(SetVariableBool), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void ExecuteCommand(const string&in)", asFUNCTION(ExecuteCommandStub), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void RegisterSettingsPage(const string&in, RenderSettingsPage@)", asFUNCTION(RegisterSettingsPage), asCALL_CDECL));
    CHECK(e->SetDefaultNamespace("UI"));
    CHECK(e->RegisterEnum("Col"));
    CHECK(e->RegisterEnumValue("Col", "Text", 0));
    CHECK(e->RegisterEnumValue("Col", "WindowBg", 2));
    CHECK(e->RegisterEnumValue("Col", "Button", 21));
    CHECK(e->RegisterEnumValue("Col", "ButtonHovered", 22));
    CHECK(e->RegisterEnumValue("Col", "ButtonActive", 23));
    CHECK(e->RegisterEnum("WindowFlags"));
    {
        const std::pair<const char *, int> wf[] = {{"None", 0}, {"NoTitleBar", 1}, {"NoResize", 2}, {"NoMove", 4}, {"NoScrollbar", 8}, {"NoScrollWithMouse", 16}, {"NoCollapse", 32}, {"AlwaysAutoResize", 64}, {"NoBackground", 128}, {"NoSavedSettings", 256}, {"NoMouseInputs", 512}, {"NoFocusOnAppearing", 4096}, {"NoBringToFrontOnFocus", 8192}, {"NoNavInputs", 262144}, {"NoNavFocus", 524288}, {"NoNav", 786432}, {"NoDecoration", 43}, {"NoInputs", 786944}};
        for (auto &p : wf) CHECK(e->RegisterEnumValue("WindowFlags", p.first, p.second));
    }
    CHECK(e->RegisterGlobalFunction("bool Button(const string&in, const vec2&in = vec2())", asFUNCTION(UIButton), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void SameLine()", asFUNCTION(UISameLine), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void Dummy(const vec2&in)", asFUNCTION(UIDummy), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool BeginTable(const string&in, int)", asFUNCTION(UIBeginTable), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void TableNextRow()", asFUNCTION(UITableNextRow), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool TableSetColumnIndex(int)", asFUNCTION(UITableSetColumnIndex), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void EndTable()", asFUNCTION(UIEndTable), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void SetNextWindowPos(const vec2&in)", asFUNCTION(UISetNextWindowPos), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("float SliderFloatVar(const string&in, const string&in, float, float, const string&in = \"%.3f\")", asFUNCTION(UISliderFloatVar), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool Begin(const string&in, int flags = 0)", asFUNCTION(UIBegin), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void End()", asFUNCTION(UIEnd), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void SetNextWindowSize(const vec2&in)", asFUNCTION(UISetNextWindowSize), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool Text(const string&in)", asFUNCTION(UIText), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool TextDimmed(const string&in)", asFUNCTION(UITextDimmed), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool TextWrapped(const string&in)", asFUNCTION(UIText), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void Separator()", asFUNCTION(UISeparator), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("bool CheckboxVar(const string&in, const string&in)", asFUNCTION(UICheckboxVar), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void PushStyleColor(Col, const vec4&inout)", asFUNCTION(UIPushStyleColor), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("void PopStyleColor(int count = 1)", asFUNCTION(UIPopStyleColor), asCALL_CDECL));
    CHECK(e->SetDefaultNamespace("Math"));
    CHECK(e->RegisterGlobalFunction("float Floor(float)", asFUNCTION(MathFloor), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("float ToDeg(float)", asFUNCTION(MathToDeg), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("float Acos(float)", asFUNCTION(MathAcos), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("float Min(float, float)", asFUNCTION(MathMin), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("float Abs(float)", asFUNCTION(MathAbs), asCALL_CDECL));
    CHECK(e->SetDefaultNamespace("Text"));
    CHECK(e->RegisterGlobalFunction("string Join(const array<string>&in, const string&in)", asFUNCTION(TextJoin), asCALL_CDECL));
    CHECK(e->RegisterGlobalFunction("string FormatFloat(double, const string&in = \"\", uint = 0, uint = 0)", asFUNCTION(TextFormatFloat), asCALL_CDECL));
    CHECK(e->SetDefaultNamespace(""));
    return true;
}

}  // namespace

extern "C" {

struct AsbState {
    int race_time;
    float axis_x[3], axis_y[3], axis_z[3];  // the car's axes in world coordinates
    float pos[3], vel[3];
    unsigned char contact[4], sliding[4];  // FL, FR, BR, BL
    float gas, brake, steer;
};

struct AsbBridge {
    asIScriptEngine *engine = nullptr;
    asIScriptModule *module = nullptr;
    asIScriptContext *ctx = nullptr;
    SimManager sim{};
    std::vector<std::string> ui;
    std::map<std::string, bool> vars;
    std::map<std::string, double> dvars;
    UiPic pic;
    std::string log, msgs, saved;
};

static void Bind(AsbBridge *b) {
    g_saved = &b->saved;
    g_ui = &b->ui;
    g_vars = &b->vars;
    g_dvars = &b->dvars;
    b->pic.lines = &b->ui;
    g_pic = &b->pic;
    g_log = &b->log;
    g_msgs = &b->msgs;
}

static void CopyOut(const std::string &s, char *buf, int len) {
    if (!buf || len <= 0) return;
    std::snprintf(buf, (size_t)len, "%s", s.c_str());
}

static int CallVoid(AsbBridge *b, const char *decl, bool withSim) {
    asIScriptFunction *f = b->module->GetFunctionByDecl(decl);
    if (!f) return -100;
    b->ctx->Prepare(f);
    if (withSim) b->ctx->SetArgObject(0, &b->sim);
    int r = b->ctx->Execute();
    if (r != asEXECUTION_FINISHED) {
        b->msgs += std::string("runtime: ") + decl + ": ";
        if (r == asEXECUTION_EXCEPTION) b->msgs += b->ctx->GetExceptionString();
        b->msgs += "\n";
        return -1;
    }
    return 0;
}

AsbBridge *asb_new(const char *plugin, char *err, int err_len) {
    AsbBridge *b = new AsbBridge();
    Bind(b);
    b->engine = asCreateScriptEngine();
    b->engine->SetMessageCallback(asFUNCTION(MessageCallback), nullptr, asCALL_CDECL);
    if (!RegisterApi(b->engine)) {
        CopyOut(b->msgs, err, err_len);
        return nullptr;
    }
    CScriptBuilder builder;
    if (builder.StartNewModule(b->engine, "plugin") < 0 || builder.AddSectionFromFile(plugin) < 0 || builder.BuildModule() < 0) {
        CopyOut(b->msgs, err, err_len);
        return nullptr;
    }
    b->module = b->engine->GetModule("plugin");
    b->ctx = b->engine->CreateContext();
    CopyOut(b->msgs, err, err_len);  // warnings, if any
    return b;
}

// Runs GetPluginInfo and Main; returns the plugin name in `out`.
int asb_init(AsbBridge *b, char *out, int len) {
    Bind(b);
    asIScriptFunction *f = b->module->GetFunctionByDecl("PluginInfo@ GetPluginInfo()");
    if (!f) return -100;
    b->ctx->Prepare(f);
    if (b->ctx->Execute() != asEXECUTION_FINISHED) return -1;
    PluginInfo *info = static_cast<PluginInfo *>(b->ctx->GetReturnObject());
    CopyOut(info ? info->Name + " " + info->Version : "", out, len);
    return CallVoid(b, "void Main()", false);
}

int asb_step(AsbBridge *b, const AsbState *s) {
    Bind(b);
    b->sim.RaceTime = s->race_time;
    Mat3 &r = b->sim.dyna.CurrentState.Location.Rotation;
    r.x = {s->axis_x[0], s->axis_x[1], s->axis_x[2]};
    r.y = {s->axis_y[0], s->axis_y[1], s->axis_y[2]};
    r.z = {s->axis_z[0], s->axis_z[1], s->axis_z[2]};
    b->sim.dyna.CurrentState.Location.Position = {s->pos[0], s->pos[1], s->pos[2]};
    b->sim.dyna.CurrentState.LinearSpeed = {s->vel[0], s->vel[1], s->vel[2]};
    for (int i = 0; i < 4; ++i) {
        b->sim.wheels.w[i].RTState.HasGroundContact = s->contact[i] != 0;
        b->sim.wheels.w[i].RTState.IsSliding = s->sliding[i] != 0;
    }
    b->sim.car.InputGas = s->gas;
    b->sim.car.InputBrake = s->brake;
    b->sim.car.InputSteer = s->steer;
    return CallVoid(b, "void OnRunStep(SimulationManager@)", true);
}

// Executes a statement in the plugin module (e.g. "ResetAttempt(); g_lastTime = -1;").
int asb_exec(AsbBridge *b, const char *code) {
    Bind(b);
    int r = ExecuteString(b->engine, code, b->module, b->ctx);
    return r == asEXECUTION_FINISHED ? 0 : -1;
}

int asb_call_string(AsbBridge *b, const char *decl, char *out, int len) {
    Bind(b);
    asIScriptFunction *f = b->module->GetFunctionByDecl(decl);
    if (!f) return -100;
    b->ctx->Prepare(f);
    if (b->ctx->Execute() != asEXECUTION_FINISHED) return -1;
    std::string *s = static_cast<std::string *>(b->ctx->GetReturnObject());
    CopyOut(s ? *s : "", out, len);
    return 0;
}

// Runs Render() and returns what the window would show, one line per item.
int asb_render(AsbBridge *b, char *out, int len) {
    Bind(b);
    b->ui.clear();
    b->pic = UiPic();
    b->pic.lines = &b->ui;
    int r = CallVoid(b, "void Render()", false);
    PicFlushRow();
    PicFlushLine();
    std::string all;
    for (auto &l : b->ui) all += l + "\n";
    CopyOut(all, out, len);
    return r;
}

int asb_messages(AsbBridge *b, char *out, int len) {
    CopyOut(b->msgs + b->log + (b->saved.empty() ? "" : "saved files:\n" + b->saved), out, len);
    b->log.clear();
    b->saved.clear();
    return 0;
}

void asb_free(AsbBridge *b) {
    if (!b) return;
    if (b->ctx) b->ctx->Release();
    if (b->engine) b->engine->ShutDownAndRelease();
    delete b;
}

}  // extern "C"

// Test driver for WallClimbCoach.as (not for players): plays a list of input
// files from TMInterface's Scripts folder, one per run. Near the end of each
// run it loads the next file, so restarting the race (Delete) plays it. It
// turns the coach's practice log on and notes each run in
// Scripts\coach_test_done.txt.
//
// The files, all made from ../../inputs/keyboard-climb-pablogd.txt except the last:
//   a07-keyboard.txt     the file itself (reaches the top, 79.6 m)
//   a07-letgo-1510.txt   "14.64 rel down" moved to 15.10 (the LET GO light shows)
//   a07-late-letgo.txt   "14.64 rel down" moved to 14.90
//   a07-left-12.96.txt   "12.86 press left" moved to 12.96 (hits the wall at 51 deg)
//   a07-igntul.txt       igntuL's TAS (`tmnf-lift inputs --replay` on his replay; goes over)

PluginInfo@ GetPluginInfo()
{
    auto info = PluginInfo();
    info.Name = "Wall Climb Coach test driver";
    info.Author = "vjeux";
    info.Version = "0.2.0";
    info.Description = "Plays A07 input files one per run so the Wall Climb Coach can be checked in the game.";
    return info;
}

array<string> g_files = {"a07-keyboard.txt", "a07-letgo-1510.txt", "a07-late-letgo.txt", "a07-left-12.96.txt", "a07-igntul.txt"};
int g_next = 0;
int g_frames = 0;
bool g_started = false;
int g_lastTime = -1;
bool g_loadedForNext = false;
bool g_sawStart = false;  // the current file has been playing since a race start
string g_done = "";

void Main()
{
    log("Wall Climb Coach test driver loaded.");
}

void Render()
{
    g_frames++;
    if (!g_started && g_frames >= 300) {
        SetVariable("wall_climb_coach_save_log", true);
        ExecuteCommand("load " + g_files[0]);
        g_next = 1;
        g_started = true;
        log("test driver: loaded " + g_files[0]);
    }
}

void OnRunStep(SimulationManager@ simManager)
{
    int t = simManager.RaceTime;
    if (t < g_lastTime) {
        g_loadedForNext = false;
    }
    g_lastTime = t;
    if (g_started && t < 1000) {
        g_sawStart = true;
    }
    if (g_started && g_sawStart && !g_loadedForNext && t > 19000) {
        g_sawStart = false;
        g_loadedForNext = true;
        g_done += "run ended at " + t + "\n";
        CommandList d;
        d.Content = g_done;
        d.Save("coach_test_done.txt");
        ExecuteCommand("load " + g_files[g_next]);
        log("test driver: loaded " + g_files[g_next]);
        g_next = (g_next + 1) % int(g_files.Length);
    }
}

// Test driver for WallClimbCoach.as (not for players): ten seconds after the
// game is up it turns the coach's practice log on, loads the keyboard climb's
// inputs (Scripts\a07-keyboard.txt) and opens A07-Race, so TMInterface plays
// the run while the coach watches. Writes Scripts\coach_test_done.txt once
// the race is past 21 s.

PluginInfo@ GetPluginInfo()
{
    auto info = PluginInfo();
    info.Name = "Wall Climb Coach test driver";
    info.Author = "vjeux";
    info.Version = "0.1.0";
    info.Description = "Plays the A07 keyboard climb so the Wall Climb Coach can be checked in the game.";
    return info;
}

int g_frames = 0;
int g_stage = 0;

void Main()
{
    log("Wall Climb Coach test driver loaded.");
}

void Render()
{
    g_frames++;
    if (g_stage == 0 && g_frames >= 600) {
        SetVariable("wall_climb_coach_save_log", true);
        ExecuteCommand("load a07-keyboard.txt");
        ExecuteCommand("map A07-Race.Challenge.Gbx");
        ExecuteCommand("map \"My Challenges\\A07-Race.Challenge.Gbx\"");
        ExecuteCommand("map \"Challenges\\My Challenges\\A07-Race.Challenge.Gbx\"");
        g_stage = 1;
        log("test driver: inputs loaded, map requested");
    }
}

void OnRunStep(SimulationManager@ simManager)
{
    if (g_stage == 1 && simManager.RaceTime > 21000) {
        g_stage = 2;
        CommandList done;
        done.Content = "race time " + simManager.RaceTime + "\n";
        done.Save("coach_test_done.txt");
        log("test driver: done");
    }
}

# Wall Climb Coach: a training overlay for A07's wall climb (TMInterface plugin)

`WallClimbCoach.as` is a TMInterface plugin for TrackMania Nations/United
Forever. While you practise A07-Race's wall climb it shows the live values
that decide the climb. After each attempt it names the first thing that went
wrong.

**Live:**
- wall angle, the angle between the car's nose and the wall: red under 45°
  (the engine ignores the wheel), yellow outside 52–62°, green inside;
- whether the front-left wheel is on the wall, and gripping or **slipping**;
- other wheels still down, vertical speed, speed.

**At the impact and at the brake release:** angle, speed, wheels down, brake,
vertical speed, grip.

**Verdict after each attempt**, the first rule broken, in the order they
happen. It keeps the last 8.

| verdict | rule (from the [study](../study/README.md)) |
|---|---|
| Hit the wall at X deg: too shallow / too steep | impact angle 52–62°, best 53–60° |
| Airborne at the impact | all four wheels on the floor when the front-left hits |
| Not braking at the impact | brake held as the front wheel hits |
| The wheel did not stay on the wall | front-left alone on the wall for 0.5 s |
| Let go … while the front-left wheel was slipping | release only while it grips |
| Let go … with other wheel(s) still down | release once only the wall wheel touches |
| Let go … before the car was rising | at least 2 m/s up at the release (4+ is safe) |
| Let go at X km/h with the angle at Y | under 100 km/h: 55–60°; over 105 km/h: 45–50° |
| Climbed to X m, then steering broke the grip | no arrow keys while climbing |
| Climbed to X m, then the front-left wheel lost grip / the angle drifted under 45° | the climb ended on the wall |
| Reached the top but did not get over | not enough speed at the top |
| Over the wall! | |

## Install

1. TMInterface 2.x (from the TrackMania ModLoader).
2. Copy `WallClimbCoach.as` into TMInterface's `Plugins` folder
   (`Documents\TMInterface\Plugins` in a default install).
3. TMInterface loads every `.as` file in that folder by itself. Settings →
   Wall Climb Coach has the window toggle and a practice log
   (`Scripts\wall_climb_coach_log.txt`, one line per attempt).

Runs made with TMInterface are tool-assisted by TMInterface's own rules. This is
a training aid; never drive record attempts with it loaded.

## Tested in the real game (2026-12-07)

On the WhiteStick box: TMNF 2.11.26 from Nadeo's installer, with TMInterface 2.2.0 and CoreMod from ModLoader's standalone package (TMInterface and CoreMod enabled in `ModLoader.ini`).

- The plugin loaded and ran unchanged.
- TMInterface played `../inputs/keyboard-climb-pablogd.txt` on A07-Race, and the coach read the same numbers the simulator gives:
  - impact at 13.34: 53.4°, 269 km/h, 4 wheels down, brake on;
  - release at 14.65: 57.9°, 95 km/h, rising at 3.0 m/s, gripping, 0 others down;
  - then **"Reached the top (79.6 m) at 37 km/h but did not get over"**, on two runs in a row.
- So the keyboard climb also happens in the real game, not only in the simulator.
- Screenshots and a clip: https://artifacts.internalmeta.com/a/1026918523804856
- `test/CoachTestDriver.as` (not for players) turns the practice log on, loads the inputs and opens the map. TMInterface's `map` command looks in `Documents\TmForever\Tracks\Challenges\`.
- TMInterface's folder follows Windows' Documents folder, which can be the one inside OneDrive.

## How it was checked before that

- Compiled with AngelScript 2.39 against stand-ins for every TMInterface API
  it uses, with the names and types from TMInterface's published declarations
  (`tools/tmnf-lift/cpp/asbridge.cpp`).
- Driven tick by tick with simulated attempts on ForeverValidator's TMNF
  physics, which reproduces igntuL's video to the hundredth:
  `tmnf-lift plugin-check`. It gave the same verdict as the Rust coach
  (`tools/tmnf-lift/src/coach.rs`) on all 2,002 attempts: 1,001 keyboard,
  1,001 analog.
- The Rust coach named a broken rule for every failed attempt among 10,002
  simulated ones.
- The plugin reads the car's rotation without assuming whether TMInterface's
  matrix fields are axes or rows; it learns this from the first seconds of
  driving. In the game it found "axes".
- The wall position is A07-Race's, and the thresholds come from two lines into
  the wall (igntuL's and pablogd's). Analog-trim climbs like igntuL's are
  covered by fewer rules than keyboard ones.

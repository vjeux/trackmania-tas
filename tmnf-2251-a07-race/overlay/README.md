# Wall Climb Coach (TMNF, A07-Race)

A training overlay for A07-Race's wall climb, as a TMInterface plugin. It tells you the one thing to do now and shows every rule of the climb as a light that turns green when you meet it. After each try it names the first thing that went wrong.

<p align="center"><img src="media/coach-run.webp" width="100%" alt="The game during one climb: the car turns into the wall, sticks, climbs and falls back, while the coach in the top-left corner goes from TURN INTO THE WALL to HOLD THE BRAKE, GET READY, LET GO OF THE BRAKE, HANDS OFF and the verdict"></p>

<p align="center">Recorded in the game (TMNF 2.11.26 with TMInterface 2.2.0) at 1080p: the coach sits in the top-left corner while you drive. The see-through car is the game's replay ghost of an earlier run. The pictures below show the window up close.<br>
Videos: <a href="media/a07-coach-run.mp4">the full clip, 1080p</a> · <a href="media/a07-letgo-slowmo.mp4">the let-go at quarter speed</a></p>

**Download: [WallClimbCoach.zip](https://github.com/vjeux/trackmania-tas/releases/download/wall-climb-coach-v0.2/WallClimbCoach.zip)** (v0.2, [release page](https://github.com/vjeux/trackmania-tas/releases/tag/wall-climb-coach-v0.2))

## Install

1. **TrackMania Nations Forever** (or United Forever), version 2.11.26. The [official installer](http://files.trackmaniaforever.com/tmnationsforever_setup.exe) already installs that version. On Steam, apply the [Steam TMNF fix](https://steamcommunity.com/sharedfiles/filedetails/?id=448953593) first.
2. **TMInterface 2**: install [TrackMania ModLoader](https://tomashu.dev/software/tmloader/). In it, install the TMInterface mod, tick it, and press Play. See [TMInterface's install guide](https://donadigo.com/tminterface/installation).
3. **The coach**: extract `WallClimbCoach.zip` into `Documents\TMInterface\Plugins`. If Windows keeps your Documents in OneDrive, use `OneDrive\Documents\TMInterface\Plugins`.
   - You get `Plugins\WallClimbCoach\WallClimbCoach.as`.
   - Keep only one copy of the file in `Plugins`.
4. **Start the game with TMInterface.**
   - TMInterface asks you to click **Stay offline**. It turns off online play and marks every replay as invalid for records.
   - The console says `Wall Climb Coach loaded.` and the coach window appears in the top-left corner.
   - `` ` `` (the key under Esc) shows and hides the console.

## Use

1. **Open A07-Race** from the White series. If your profile has not unlocked it yet: Play → Browse → Campaigns → Nations → White → A07-Race.
2. **Drive to the checkpoint** as usual, holding accelerate the whole time. After the checkpoint, the coach wakes up in the corridor beside the wall.
3. **Do what the banner says:**
   - **TURN INTO THE WALL**: hit the wall at 53-60° with all four wheels down, braking (down arrow) as the front wheel hits.
   - **HOLD THE BRAKE**: keep braking. The banner lists what is still missing.
   - **GET READY...**: everything is green, but the car is not rising fast enough yet.
   - **LET GO OF THE BRAKE!**: let go of the brake and keep accelerating.
   - **HANDS OFF, CLIMBING**: no steering until the top.
4. **Read the verdict.** After the try, the banner names the first rule you broke and how to fix it. Delete restarts the race.

### Watch it first

TMInterface can drive the keyboard line from this repo, so you can see every step light up before you try it yourself:

1. Copy [`inputs/keyboard-climb-pablogd.txt`](../inputs/keyboard-climb-pablogd.txt) into `Documents\TMInterface\Scripts`.
2. Open the console, type `load keyboard-climb-pablogd.txt`, then press Enter.
3. Start A07-Race, or press Delete if you are already in it. TMInterface drives, and the coach goes through every step. It ends on REACHED THE TOP, NOT OVER (79.6 m).
4. Type `unload` to drive yourself again.

### Settings

Open the Settings tab in TMInterface's window, then the Wall Climb Coach page. The same settings work from the console:

| console | what it does |
|---|---|
| `set wall_climb_coach_show false` | hides the window (`true` shows it) |
| `set wall_climb_coach_x 24`, `set wall_climb_coach_y 24` | moves the window (pixels from the top-left corner) |
| `set wall_climb_coach_save_log true` | keeps a practice log, one line per try, in `Documents\TMInterface\Scripts\wall_climb_coach_log.txt` |

TMInterface remembers these between sessions.

<p align="center"><img src="media/tmi-settings.jpg" width="500" alt="TMInterface's Settings tab with the Wall Climb Coach page"></p>

**This is a training aid.** With TMInterface loaded, runs are tool-assisted under TMInterface's rules. Before a record attempt, untick TMInterface in ModLoader.

## What the window shows

<table>
<tr><td align="center"><b>Turning in</b></td><td align="center"><b>On the wall</b></td></tr>
<tr><td><a href="media/frame-turn-in.jpg"><img src="media/ui-turn-in.jpg" alt="TURN INTO THE WALL"></a></td><td><a href="media/frame-hold-the-brake.jpg"><img src="media/ui-hold-the-brake.jpg" alt="HOLD THE BRAKE"></a></td></tr>
<tr><td align="center"><b>Almost</b></td><td align="center"><b>Now</b></td></tr>
<tr><td><a href="media/frame-get-ready.jpg"><img src="media/ui-get-ready.jpg" alt="GET READY"></a></td><td><a href="media/frame-let-go.jpg"><img src="media/ui-let-go.jpg" alt="LET GO OF THE BRAKE"></a></td></tr>
<tr><td align="center"><b>Climbing</b></td><td align="center"><b>At the top</b></td></tr>
<tr><td><a href="media/frame-climbing.jpg"><img src="media/ui-climbing.jpg" alt="HANDS OFF, CLIMBING"></a></td><td><a href="media/frame-top.jpg"><img src="media/ui-top.jpg" alt="HANDS OFF, CLIMBING at 79.5 m"></a></td></tr>
<tr><td align="center"><b>Verdict: reached the top</b></td><td align="center"><b>Verdict: let go late, ran out of speed</b></td></tr>
<tr><td><a href="media/frame-verdict-top.jpg"><img src="media/ui-verdict-top.jpg" alt="REACHED THE TOP, NOT OVER"></a></td><td><a href="media/frame-verdict-ran-out-of-speed.jpg"><img src="media/ui-verdict-ran-out-of-speed.jpg" alt="THE CLIMB RAN OUT OF SPEED"></a></td></tr>
<tr><td align="center"><b>A bad hit: restart</b></td><td align="center"><b>igntuL's TAS: over the wall</b></td></tr>
<tr><td><img src="media/ui-restart.jpg" alt="RESTART: TURN IN MORE"></td><td><img src="media/ui-over.jpg" alt="OVER THE WALL!"></td></tr>
</table>

Click a picture for the whole screen. The let-go at quarter speed:

<p align="center"><img src="media/letgo-slowmo.webp" width="100%" alt="At quarter speed: the car on the wall while the banner goes HOLD THE BRAKE, GET READY, LET GO OF THE BRAKE, then HANDS OFF, CLIMBING as the car starts up the wall"></p>

**The banner** at the top says what to do now:

| colour | banner | when |
|---|---|---|
| grey-blue | TURN INTO THE WALL: hit it at 53-60°, wheels down, braking | in the corridor before the wall |
| amber | HOLD THE BRAKE: wait: *what is still missing* | on the wall, not ready to let go |
| yellow | GET READY...: rising *x* m/s, let go at 5 | every other light green, rising 3+ m/s (5+ over 102.5 km/h) |
| green | LET GO OF THE BRAKE! | every light green, rising 5+ m/s (7+ over 102.5 km/h) |
| blue | HANDS OFF, CLIMBING: *y* m, the top is 80 m | after you let go |
| red | RESTART: *the fix* | the hit already broke a rule, so this try cannot climb |
| red / orange / teal / green | the verdict | after the try |

**The checklist** has three steps. Each row shows a name, a light or a meter, your value and the target:

1. **HIT THE WALL**
   - Angle: a meter from 40 to 70°, green at 53-60°.
   - Wheels down: three lights, one per wheel off the wall.
   - Brake: one light.
2. **HOLD BRAKE, LET GO**
   - Wall wheel: gripping or slipping.
   - Wheels up: three lights.
   - Rising: vertical speed on a meter from 0 to 8 m/s. Red under 2, yellow up to the let-go point, green from it on.
   - Angle: the green band depends on your speed: 55-60.5° under 100 km/h, 45-50.5° over 105 km/h, either band in between.
   - Speed: blue, because there is no wrong value. Faster climbs higher.
3. **CLIMB, HANDS OFF**
   - Height: a meter from 64 to 82 m; the top is 80 m.
   - Angle: live during the climb, then the lowest it got. Above 45° is good.
   - Steering: none below 78 m. At the top, steering is how you get over.

**Meters** are rows of dots coloured by zone (red, yellow, green). They light up to your value.

**Step pills:**
- NOW: the step you are on.
- OK: the step is done.
- FIX: this step failed.
- RISKY: you let go outside the keyboard rules, but the car is still climbing. Analog trim can do that.

**Tries:** the last 14 tries, each shown as the step that failed (1, 2, 3), TOP or OVER, plus the counts.

## When the LET GO light turns green

The light turns green when every other light is green and the car rises at 5 m/s or more. Over 102.5 km/h it needs 7 m/s.

`tmnf-lift cue-eval` tested this rule on 6,001 simulated keyboard tries with jittered inputs:
- The light came on in 255 of them.
- Letting go within 0.3 s of the light climbed past 70 m in 95.3-95.7 % of those tries.
- 73 % of those tries reached the top.
- The light stays on for 0.66 s (median), so it can be followed by hand.
- With 4 and 6 m/s as the thresholds, only 78 % climbed.
- On 6,001 analog tries, letting go at the light climbed in 98.8 % of them.

**Letting go sooner climbs higher, but fails more often.** The yellow banner says so.

| let go at (base keyboard line) | rising | peak |
|---|---|---|
| 14.64 | 3.0 m/s | 79.6 m (top) |
| 14.80 | 4.7 m/s | 78.3 m |
| 14.90 (the light is green) | 5.7 m/s | 77.7 m |
| 15.10 | 7.6 m/s | 77.2 m |
| never | | 76.1 m |

Holding the brake does not stop the climb, because the wall wheel keeps its grip.

## Verdicts (the first rule broken)

| banner | rule (from the [study](../study/README.md)) |
|---|---|
| TURN IN MORE / TURN IN LESS: hit at *x*°, aim 53-60° | impact angle 52-62°, best 53-60° |
| LAND BEFORE THE WALL | all four wheels on the floor when the front-left hits |
| BRAKE AS YOU HIT | brake held as the front wheel hits |
| THE WHEEL DID NOT STICK | front-left alone on the wall for 0.5 s |
| LET GO OF THE BRAKE ON THE WALL | let go before the wheel comes off |
| LET GO LATER: the wall wheel was still slipping | let go only while it grips |
| LET GO LATER: *n* wheels were still down | let go once only the wall wheel touches |
| LET GO LATER: rising only *x* m/s | at least 2 m/s up at the release; the light waits for 5 |
| WRONG ANGLE FOR YOUR SPEED | under 100 km/h: 55-60°; over 105 km/h: 45-50° |
| HANDS OFF WHILE CLIMBING | no steering while climbing |
| THE WALL WHEEL LOST GRIP | the climb ended with the wheel slipping |
| THE ANGLE FELL UNDER 45° | the wheel left the wall with the angle under 47° |
| THE CLIMB RAN OUT OF SPEED | the wheel left the wall with the angle fine; let go at more speed |
| REACHED THE TOP, NOT OVER | not enough speed at the top (igntuL let go at 121 km/h) |
| OVER THE WALL! | |

Braking again on the wall before the car rises cancels the release, as in igntuL's run.

## Tested in the real game (2026-12-07)

The tests ran on the WhiteStick box: TMNF 2.11.26 from Nadeo's installer, with TMInterface 2.2.0 and CoreMod from ModLoader's standalone package (TMInterface and CoreMod enabled in `ModLoader.ini`).

**The install and use steps above:**
- The zip's `Plugins\WallClimbCoach\WallClimbCoach.as` loads (`Wall Climb Coach loaded.`).
- Its page shows under Settings.
- `load keyboard-climb-pablogd.txt` typed in the console, then a race start, played the keyboard line to REACHED THE TOP, NOT OVER.
- `unload` and `set wall_climb_coach_x` worked from the console.

**v0.2:** TMInterface played five input files on A07-Race. The coach gave the simulator's verdict every time:

| inputs | verdict in the game |
|---|---|
| `../inputs/keyboard-climb-pablogd.txt` | REACHED THE TOP, NOT OVER: peak 79.6 m at 37 km/h |
| same, let go at 15.10 | the light went GET READY, then LET GO; THE CLIMB RAN OUT OF SPEED: peak 77.2 m |
| same, let go at 14.90 | THE CLIMB RAN OUT OF SPEED: peak 77.7 m |
| same, turning in 0.1 s late (left at 12.96) | RESTART: TURN IN MORE at the hit (51.3°) |
| igntuL's TAS | OVER THE WALL!: let go at 123 km/h |

The game test caught a wrong verdict. Version 0.1 blamed the 45° limit whenever the wheel left the wall below the top. In the game, one such try's lowest angle was 56°. The coach now checks the angle when the wheel leaves the wall.

**v0.1:** the same keyboard inputs gave the simulator's impact (13.34: 53.4°, 269 km/h, 4 wheels down, brake on) and release (14.65: 57.9°, 95 km/h, rising 3.0 m/s). The verdict was "reached the top (79.6 m) at 37 km/h but did not get over", on two runs in a row.

How to run the in-game test:
- `test/CoachTestDriver.as` is not for players.
- It turns the practice log on and loads its list of input files from `Scripts`, one per run. Each restart (Delete) plays the next file.
- Remove it after the test. Also turn the practice log off again; TMInterface keeps it in `builtin.txt`.
- When a TAS input file finishes the track, the game saves the time, the medals and an autosave replay to the local profile. Delete them after the test.
- TMInterface's folder follows Windows' Documents folder, which can be the one inside OneDrive.

## How it was checked before that

- Compiled with AngelScript 2.39 against stand-ins for every TMInterface API
  it uses, with the names and types from TMInterface's published declarations
  (`tools/tmnf-lift/cpp/asbridge.cpp`).
- `tmnf-lift plugin-check` drives the plugin tick by tick with simulated
  attempts on ForeverValidator's TMNF physics, which reproduces igntuL's video
  to the hundredth.
  - It gave the same verdict as the Rust coach (`tools/tmnf-lift/src/coach.rs`) on all 2,002 attempts: 1,001 keyboard, 1,001 analog.
  - `--render-at` prints the window as text at given race times.
- The Rust coach named a broken rule for every failed attempt among 10,002
  simulated ones.
- The plugin reads the car's rotation without assuming whether TMInterface's
  matrix fields are axes or rows; it learns this from the first seconds of
  driving. In the game test (TMInterface 2.2.0) the console logged
  `rotation layout rows`.
- The wall position is A07-Race's, and the thresholds come from two lines into
  the wall (igntuL's and pablogd's). Analog-trim climbs like igntuL's are
  covered by fewer rules than keyboard ones.

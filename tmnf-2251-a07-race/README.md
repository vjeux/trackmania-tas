# A07-Race (TMNF): the wall climb on keyboard

**The wheel sticks only while the car is yawed more than 45° into the wall. The
lift comes from that wheel's sideways grip, and one full-lock keyboard steer
input during the climb breaks the grip at once. A keyboard-only stick and lift
from a real human line exists: it reaches 79.61 m against the 80 m wall top.
It is frame-perfect, though: with ±10 ms of human timing noise it lifts 1.4 %
of the time. Getting over onto the finish platform on keyboard was not found.**

Subject: igntuL's "A07🕴[TAS]" (YouTube BqlLfSxq-X8, 2026-12-06, inputs on pastebin
kGveTcvF). It climbs the corridor wall after the checkpoint and goes over it onto
the finish ramp: **19.398** on ForeverValidator, against a human WR of 26.17
(raceta). The ask was keyboard ("human") inputs for the stick and the lift from the
human approach at the checkpoint, and which inputs raise or lower the chance of
lifting.

Everything here is simulated with [ForeverValidator](https://github.com/Skycrafter-dev/ForeverValidator)
(the physics behind ForeverTAS) through `tools/tmnf-lift`. Controls:

- raceta's WR replay validates (26.179, max deviation 0);
- all **100** top TMX replays re-simulate from their extracted inputs to their declared time;
- igntuL's inputs finish at 19.398;
- a snapshot restore matches a full run to 0.000 m.

## 1. What decides the stick and the lift (read from the engine code)

1. **The 45° rule.** A wheel contact only counts as a wheel touching ground while
   the contact normal, in the car's frame, has a sideways component under
   sin 45° = 0.7071 (`WheelAbsorbContact`, `engine/scene/scene_vehicle_car_wheels.cpp`).
   Against this wall that means **the car must point more than 45° into the wall**.
   Below that the front-left wheel touching the wall is a body bump and the car
   bounces off. The logs call this number `nlx`: it is the wall normal read on the
   car's sideways axis.
2. **The lift is tire side grip.** With the wall as its "ground", the front-left
   wheel's side axis is built from the wall normal. It ends up along the car's own
   **up** axis (`optimized_cpu_vehicle_forces.cpp`, side force). The grip force
   opposes the car's slide along that axis, which pushes the car up the wall. It is
   capped by the grip limit. Above the cap the wheel goes to **slipping**: the side
   friction is scaled down and the climb dies.
3. **Steering rotates that side axis toward the car's nose.** Full lock (keyboard)
   makes the requested side force jump past the grip limit, and the wheel slips in
   one tick. A **single 10 ms left tap** at 14.45 turns the climb's +13 m/s² into
   −12 m/s². The wheel stays slipping until it leaves the wall.
4. **The car drifts out of the 45° rule during the climb.** igntuL holds an analog
   **−0.1** (10 % left), which keeps `nlx` at 0.64–0.69. Released to neutral at
   14.25 s, the same car climbs for 0.25 s and then crosses 0.7071 at 14.53 s; the
   wheel is rejected. Released at 14.65 s or later, once the climb is going at
   ~7 m/s up, **neutral carries it to 81.2 m by itself**.
5. **Brake.** Holding brake makes the front-left wheel slip during the slide.
   Releasing it restores grip, and that release is the climb trigger.

![cone](plots/cone.png)

*`nlx` (the 45° rule) over race time 13.0–17.5 s. Red line: the 0.7071 limit.
Red: igntuL, riding just under the limit. Green: igntuL released to neutral at
14.25, which touches the limit and loses the wheel. Blue: the keyboard climb,
which starts deep (0.53) and has room to drift.*

## 2. Inputs, ranked by what they do to the lift (measured)

- **Any steer key while the car climbs: kills it.** Full lock is never a trim, and
  tapping doesn't average out: periodic left taps (1 tick in every 2 up to 1 in
  every 20, and 2–6 tick bursts) all fail (best 69.7 m).
  Hands off the arrows from the brake release until the car is near the top.
- **Releasing accelerate while climbing:** slows the outward drift (+0.055 vs
  +0.083 per second at the start of the climb) and costs some climb
  (8.6 vs 10.9 m/s²). A throttle bang-bang controller still didn't sustain a
  climb from igntuL's release state.
- **What makes keyboard work: start the climb deep inside the 45° rule.** In the
  keyboard run the car is turned well past 45° (`nlx` 0.32) by holding left
  through the impact. A right tap under brake then brings it back to 0.53. Released
  there, neutral has two seconds of drift before the limit.
- **The brake release is the forgiving input.** −100..+100 ms still lifts; −10..+70
  reaches the top.
- **The slide inputs are not forgiving.** The brake press at the impact, the left
  release and the right press each have a **0 ms window** in the best run below.
  That is the "getting the wheel stuck reliably" problem in numbers.

## 3. Runs

| run | inputs | impact | peak | over | finish |
|---|---|---|---|---|---|
| igntuL TAS | analog | 13.00 s, 244.5 km/h, 57.4° | 81.15 m at x 412.6 | 16.75 s at x 421 | **19.398** |
| igntuL, keyboard from 16.20 (over phase only) | analog → keyboard | same | 81.14 m | 16.81 s | 19.926 |
| igntuL, neutral from 14.25 | analog → neutral | same | 65.77 m | — | — |
| **keyboard climb, pablogd's 26.20 line to the CP** | **keyboard** | 13.32 s, 268.7 km/h, 53.3° | **79.61 m at x 396.9** | — | — |

The keyboard climb uses pablogd's real keyboard inputs (TMX replay 8744922) up to
the checkpoint at 12.50, then keyboard only:

```
12.86 rel right / press left   (turn into the wall, held through the impact at 13.32)
13.32 press down               (brake on the impact tick)
13.83 rel left
13.97 press right              (counter-steer under brake, 150 ms)
14.12 rel right
14.64 rel down                 (release: the climb; accelerate only from here)
```

Full script: [inputs/keyboard-climb-pablogd.txt](inputs/keyboard-climb-pablogd.txt) (ForeverTAS / TMInterface format).

![side view](plots/climb-side.png)

*Side view along the corridor: x 285–455 m left to right, height 63–83 m bottom to
top. Grey lines: the floor (64 m) and the wall top (80 m). Green band: the
finish-area x range (416–448 m); going over the wall anywhere else drops into the
void. Dots every 0.5 s. Red: igntuL. Blue: the keyboard climb, same path, 0.4 m
short of the top and 16 m before the finish area. Green: igntuL released to
neutral at 14.25.*

## 4. Timing tolerance of the keyboard climb

Each key event shifted alone (`robust`): `T` top (≥ 79 m), `L` lift (≥ 70 m),
`s` stuck only, `.` nothing:

```
event \ shift (ms)   -100 -90 -80 -70 -60 -50 -40 -30 -20 -10   0  10  20  30  40  50  60  70  80  90 100   lift window
12.86 rel right         .   .   .   .   .   .   .   .   .   s   T   T   T   T   T   T   T   T   T   T   T   0..100
12.86 press left        .   .   .   .   .   .   .   .   .   s   T   T   T   T   T   T   .   .   .   .   .   0..50
13.32 press down        .   s   .   s   s   .   s   s   s   s   T   s   s   .   s   .   s   .   s   .   .   0..0
13.83 rel left          .   .   .   .   .   .   .   .   .   .   T   s   s   s   .   s   .   s   .   .   .   0..0
13.97 press right       .   .   s   s   s   s   s   s   s   s   T   s   s   .   .   .   .   .   .   .   .   0..0
14.12 rel right         .   s   s   s   s   s   L   s   L   L   T   s   s   s   s   L   s   s   s   s   s   -40..50 (scattered)
14.64 rel down          L   L   L   L   L   L   L   L   L   T   T   T   T   T   T   T   T   T   L   L   L   -100..100
```

All keys jittered at once (1000 runs each, normal noise, rounded to 10 ms):

| timing noise | wheel stuck | lift ≥ 70 m | top ≥ 79 m | over | finish |
|---|---|---|---|---|---|
| ±5 ms | 86.0 % | 20.2 % | 17.8 % | 0 % | 0 % |
| ±10 ms | 60.9 % | 1.4 % | 0.3 % | 0 % | 0 % |
| ±20 ms | 29.3 % | 0.2 % | 0 % | 0 % | 0 % |
| ±40 ms | 12.3 % | 0.1 % | 0 % | 0 % | 0 % |

Getting the wheel stuck is fairly forgiving. Turning the stuck wheel into a climb is
the frame-perfect part. A search over programs scored by their success under
±10 ms noise topped out at 4 jittered runs in 24 lifting.

## 5. Igntul's keyboard baseline, read off its clip

The clip's input display switches from analog to keyboard boxes at ~13.2 s (its
CP: 12.80, 230 km/h). Read frame by frame (±30 ms): left 13.27–13.43 · brake 13.54 ·
left + brake 13.59–14.24 · right + brake 14.35–14.68 · brake · left + brake
14.95–15.06 · release 15.11 · accelerate only (climb). It has the same shape as the
run above: hold left through the impact, counter-steer under brake, release. Its
prefix isn't public, so it can't be replayed exactly.

## 6. Not found: over and finish on keyboard

The keyboard climb tops out 0.4 m under the wall top and 16 m before the finish
area. igntuL's climb starts at 121 km/h; this one starts at 95 km/h, having braked
1.3 s through the slide.

What was tried for a higher, later climb, with no keyboard run over the wall:

- island hill-climbing with release scans, with extra brake-gap and coast windows;
- time-shifted programs;
- late turns into the wall;
- random program scans on 12 other keyboard human lines (TMX top 100);
- beam searches over the top phase;
- two-tap scans at the top;
- igntuL's own approach with keyboard from 12.9 s (best 70.3 m).

The quantized igntuL run shows that keyboard can do the over phase from a strong
enough climb.

## What it takes, and a training overlay

- [study/README.md](study/README.md): what a climb needs at the impact, the brake release and during the climb, from 50,002 simulated attempts.
- [overlay/](overlay/README.md): `WallClimbCoach.as`, a TMInterface plugin that coaches you through the climb:
  - a banner says the one thing to do now (turn in, hold the brake, get ready, LET GO, hands off);
  - each rule is a light or a meter that turns green;
  - after the try it names the first rule you broke.

  The LET GO light comes on at 5+ m/s rising; letting go on it climbed in 95 % of the simulated keyboard tries. Tested in the real game: the keyboard climb reaches 79.6 m there too ([screenshots and clip](https://artifacts.internalmeta.com/a/1026918523804856)).
- The simulator reproduces igntuL's YouTube run exactly: checkpoint split 12.36, finish 19.39, and all 24 speedometer readings from 13.38 to 16.94 match.

## Reproduce

```
export FV_DIR=.../ForeverValidator TMNF_PACKS=.../TmNationsForever/Packs
cd tools/tmnf-lift && cargo build --release
tmnf-lift score  --map A07-Race.Challenge.Gbx --scripts inputs/keyboard-climb-pablogd.txt
tmnf-lift robust --map A07-Race.Challenge.Gbx --script inputs/keyboard-climb-pablogd.txt --cut 12500
tmnf-lift plot   --map A07-Race.Challenge.Gbx --scripts igntul.txt,inputs/keyboard-climb-pablogd.txt --out side.png
```

Map: TMX 2251 (`tmnf.exchange/trackgbx/2251`). Human replays: `tmnf-lift fetch --track 2251`.

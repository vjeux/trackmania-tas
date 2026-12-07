# What it takes to wall-climb A07 (simulated parameter study)

50,002 simulated attempts on ForeverValidator. The same simulator reproduces
igntuL's YouTube run to the hundredth and to every km/h shown on the
speedometer.

Three groups of attempts:

- **tas**: 20,001 copies of igntuL's analog TAS with its inputs shifted,
  scaled and jittered after the checkpoint.
- **kbd**: 10,001 copies of the keyboard climb (pablogd's line) with each
  key time jittered by 5–80 ms.
- **kbdrand**: 20,000 random keyboard programs from pablogd's line.

Every attempt is released (accelerate only, no brake, no steer) at every
20 ms tick its front-left wheel is on the wall. That gives 2.86 million
release moments, each logged with the car's state and how high it then
climbed.

Reports: `report-tas.txt`, `report-kbd.txt`, `report-kbdrand.txt`
(`tmnf-lift study` + `tmnf-lift study-report`).

The **wall angle** is the angle between the car's nose and the wall: 90° is
nose straight in, 0° is parallel. The engine counts a wheel touching the wall
only while this angle is above 45°.

## At the impact

- **Angle at least 52°.** Of 11,364 random keyboard impacts below 52.3°, none
  kept the wheel stuck for half a second. Best is about 53–60°. Above 60° sticking
  falls off again (1.8 % at 60–65°, 0.2 % at 65–70°).
- **No airtime.** 1,884 of the 1,892 attempts that could still climb hit the
  wall with all four wheels on the floor.
- **Brake held at the moment of impact.** All 1,199 climbable TAS attempts and
  676 of the 693 climbable keyboard ones were braking when they hit.
- **Where along the wall doesn't matter by itself.** On pablogd's line, a steep
  enough angle is only possible before x 315, because after that the car
  already runs parallel to the wall.

## At the brake release (where the climb starts)

- **The front-left wheel must be gripping, not slipping.** Releases with it
  slipping: 1,165,752, climbs 24 (0.002 %).
- **The other three wheels must be in the air.** Lift 3–6 % with all three in
  the air, at most 1.3 % with any of them still touching.
- **The car must already be rising.** With 55–60° on the keyboard line:
  - 0–1 m/s up: 2 %
  - 2–3 m/s: 52 %
  - 3–4 m/s: 58 %
  - 4–6 m/s: 97 %
- **The angle has to match the speed.** Releases rising at least 2 m/s,
  gripping, other wheels in the air:
  - 80–90 km/h: 95 % at 55–60°, 26 % at 50–55°, 19 % at 60–65°
  - 90–100 km/h: 72 % at 55–60°
  - 110–120 km/h: 65 % at 45–50°, 3 % at 50–55°, 0 % at 55–60°
  - 120–130 km/h: 30 % at 45–50°

  igntuL's run sits at the fast, shallow end, riding 2–5° inside the limit.
  The keyboard climb is the slow, deep version.
- **A steady angle.** On the keyboard line at 55–60°: 76 % lift when the angle
  holds within ±5°/s, under 20 % while it swings.

## During the climb

- **No steering keys.** Full lock makes the wheel slip in one tick.
- **The angle drifts toward 45°.** The climb has to reach the top before the
  angle crosses 45°. The keyboard climb takes 2 s to drift from 58° to 45°.
- **How high it goes depends on the speed when the climb starts.**
  - 95 km/h tops out at 79.6 m, just under the 80 m wall top.
  - igntuL starts at 121 km/h and reaches 81.2 m, which gets him over.

These thresholds come from two approach lines (igntuL's and pablogd's). Other
lines may shift them.

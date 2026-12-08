# tmnf-lift

TMNF (TrackMania Nations/United Forever) analysis tool built on
[ForeverValidator](https://github.com/Skycrafter-dev/ForeverValidator)'s exact
reconstruction of the game's physics. Written for A07-Race's wall climb
(igntuL's "wingardium leviosa" TAS, 2026-12-06): which keyboard inputs make the
front-left wheel stick to the wall and lift the car, and how much timing slack
a human has. See `../../tmnf-2251-a07-race/README.md` for the results.

It is its own Cargo workspace (like `fk`): it links ForeverValidator's C++
static libraries through a small C ABI (`cpp/fvbridge.cpp`), so it is not part
of `tools/`'s workspace build.

## Build

1. ForeverValidator, CPU backends only, position-independent, no LTO (rust-lld
   cannot read GCC LTO archives):

   ```
   git clone https://github.com/Skycrafter-dev/ForeverValidator
   cd ForeverValidator
   cmake -S . -B build/cpu -DCMAKE_BUILD_TYPE=Release \
     -DFOREVERVALIDATOR_ENABLE_VULKAN=OFF -DFOREVERVALIDATOR_ENABLE_CUDA=OFF \
     -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DFOREVERVALIDATOR_ENABLE_RELEASE_IPO=OFF
   cmake --build build/cpu -j
   ```

2. `FV_DIR=/path/to/ForeverValidator cargo build --release` here.

3. Game files: the `Packs` folder of a TMNF install is enough for Stadium maps
   (ForeverValidator's README asks for TMUF; Stadium only needs
   `Game.pak`, `Resource.pak`, `Stadium.pak` and `packlist.dat`). Without the
   game: the official installer `files.trackmaniaforever.com/tmnationsforever_setup.exe`
   is a 7-Zip SFX around an Inno Setup installer — `7zz x` it, then
   `innoextract -e` the inner `TmNationsForever_Setup_Tmp.exe`; the files land in
   `app/Packs`. Pass `--packs DIR` or set `TMNF_PACKS`.

## Commands (all take `--map MAP.Challenge.Gbx`)

| command | what |
|---|---|
| `selftest --prefix-script S --tas-script T` | controls: snapshot == full run, cross-clone restore, a known TAS scored |
| `run --script S [--csv F] [--print-every MS]` | simulate a TMInterface/ForeverTAS input script; checkpoints, finish, per-tick trace |
| `score --scripts A,B` | climb metrics per script (contact, stuck ticks, height, over, finish) |
| `inputs --replay R` | a replay's inputs as a script |
| `fetch --track ID --out DIR` / `prefixes --dir DIR --out DIR` | TMX replays, their inputs, keyboard-only flag, checkpoint state |
| `scene` / `slice --x X --window ...` | collision mesh: planes in a box, cross-sections |
| `response --script S --cuts T,.. --steers s/acc/brk,..` | vertical acceleration, yaw-cone drift and grip for held inputs |
| `probe`, `tapscan`, `tapscan2` | constant/tapped continuations from a state |
| `relscan` / `progclimb` | keyboard approach programs; every release tick scanned; hill climbing |
| `robclimb` | programs scored by success under timing noise |
| `robust --script S --cut T` | single-key shift table and Monte Carlo timing tolerance |
| `beam` | beam search over keyboard blocks with rollout values |
| `plot --scripts A,B --out F.png` | side view of the climb (x along the corridor vs height) |
| `study --family tas\|kbd\|kbdrand` / `study-report` | disturbed attempts released at every wall tick; success rates, angle x speed maps, decision trees (`--release-filter`, `--attempt-filter`) |
| `coach-eval` | the wall-climb coach (`src/coach.rs`) on simulated attempts: its verdict against what happened |
| `cue-eval --releases A.tsv,.. [--grid "vs:vf,.."]` | a let-go cue (rising speed for slow:fast, plus the coach's other rules) on `study` release logs: how often it lights, climb and top rates when letting go 0–0.3 s after it, how long it stays on |
| `plugin-check --plugin X.as` | compiles the TMInterface overlay plugin against stand-ins of the API it uses and compares it with the coach tick by tick (build with `AS_SDK=<AngelScript SDK>`, its `sdk/angelscript/lib/libangelscript.a` built); `--render-attempt K --render-at T1,T2` prints the window as coloured text, `--compile-only` checks any plugin |
| `box --do windows\|shot\|focus\|rects\|raise\|key\|click\|type\|launch\|quit\|files\|cat` | drive TMNF on the WhiteStick box through `~/bin/whitestick`: window list, desktop grab (ffmpeg gdigrab), focus, keys and clicks (user32 via a PowerShell file on the box); `--proc NAME` picks the process for `rects`/`raise` (`raise` also restores a minimized window), `--no-focus` sends keys, clicks and typed text without the focus dance |
| `edit-script`, `quantize`, `progscript`, `hud-keys` | script edits; analog to keyboard; program to script; read a clip's key display |

Script times are the race clock; an input at time T acts on the simulation at
race start + 10 ms + T, as in ForeverTAS. Keyboard left/right fold into analog
steering at ±65536, as ForeverTAS and the game do.

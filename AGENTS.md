# Working on taut

To *use* taut, read `skills/taut/SKILL.md`. This file is for changing it.

```sh
cargo test --release                              # run before and after every change
cargo run --release --example eval -- in.wav out.wav 1.25
```

## Layout

| File | Role |
|---|---|
| `src/main.rs` | command line |
| `src/stretch.rs` | chunks, threads, settings (`Config`) |
| `src/band.rs` | analysis and synthesis at one window length |
| `src/integrate.rs` | output phases |
| `src/cycle.rs` | the voice method; keeping pulses sharp in mixes; voice detection |
| `src/timemap.rs` | source time to output time; attacks at original speed |
| `src/onset.rs`, `src/tempo.rs` | attacks; tempo and beats |
| `src/wav.rs`, `src/aiff.rs`, `src/flac.rs`, `src/mp3.rs`, `src/m4a.rs`, `src/aac.rs`, `src/alac.rs` | reading and writing files |
| `src/system.rs` | reading anything else macOS can open |
| `src/fft.rs`, `src/vmath.rs` | FFTs; vectorised maths |
| `bench/` | comparison with other engines, blind test |

## Rules

- No third-party crates.
- Do not read or copy code from GPL stretchers such as Rubber Band.
- Output must be identical for any number of threads, and transparent at ratio 1.
- A result over full scale is turned down as a whole, just enough, unless `--keep-level` is given. No limiter,
  and never make anything louder.
- All channels share one rotation per bin. Never treat channels separately.
- Audio under `test-audio/`, `listen/` and `bench/renders/` is private. Never commit it.
- Tests use generated audio only.

## Judging a change to the sound

Averages hide faults. A change must pass `tests/quality.rs` (pure tones, clicks, held notes under
drums), then improve `bench/bench.py` scores on varied material, at small ratios (0.96, 1.04) as well
as large ones. Render the benchmark again before quoting numbers from the README. When scores and
ears disagree, ears win.

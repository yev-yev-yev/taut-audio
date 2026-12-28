# <img src="assets/logo.svg" alt="taut" width="260">

Change the speed of audio. Keep the pitch.

```sh
taut song.wav 1.01
```

That's it. This makes `song-1.01.wav`, 1% faster. No settings needed.

## Why

Ableton's Complex and Complex Pro sound great, but you can only use them inside Ableton.
The open source tools I tried made voices sound tinny and metallic.
I wanted something that sounds great, runs fast, and is open source.

On average, taut beats both Ableton modes at every warp amount in [my benchmarks](#benchmarks).

## Examples

```sh
taut song.wav 0.99            # 1% slower
taut song.wav 128bpm          # change the tempo to 128
taut song.wav 0:30            # make it exactly 30 seconds
taut song.wav 1.01 new.wav    # choose the output name
```

It finds the tempo, the beats and solo voices by itself. Stereo and surround both work.

It is especially good with voices. They get their own method, which keeps them clear instead of metallic.

## Install

Mac and Linux, with [Homebrew](https://brew.sh):

```sh
brew install yev-yev-yev/tap/taut
```

Windows, with [Scoop](https://scoop.sh):

```sh
scoop install https://github.com/yev-yev-yev/taut-audio/releases/latest/download/taut.json
```

Ubuntu, Debian and Fedora: get the `.deb` or `.rpm` from the [downloads](https://github.com/yev-yev-yev/taut-audio/releases/latest).
There are plain downloads for every system too.

Or build it with [Rust](https://rustup.rs) 1.88+:

```sh
cargo install --git https://github.com/yev-yev-yev/taut-audio
```

Reads WAV, AIFF, FLAC, MP3 and M4A with its own decoders.
Anything else needs [`ffmpeg`](https://ffmpeg.org).

## Useful flags

```sh
taut song.wav --info                   # show length, tempo and type
taut song.wav 128bpm --from 124        # if taut detects the wrong tempo
taut drums.wav 128bpm --straighten     # even out a tempo that drifts
```

## All flags

| Flag | What it does |
|---|---|
| `--info` | Shows length, tempo and type. Changes nothing. |
| `--from 124` | Gives the current tempo. Use with `128bpm`. |
| `--straighten` | Evens out a tempo that drifts. Use with `128bpm`. |
| `--voice` | Treats the file as a solo voice, if taut misses it. |
| `--music` | Treats the file as music, if taut mistakes it for a solo voice. |
| `--bits 24` | Saves as 16, 24 or 32-bit. The default is 32-bit float. |
| `--keep-level` | Leaves the volume alone. By default, a result that would distort is turned down just enough. |
| `--warp times.txt` | Moves moments to new times. Replaces the speed. See below. |
| `--force` | Replaces the output file if it exists. Automatic names get a number instead. |
| `--json` | Prints the result as JSON. |
| `--quiet` | Prints only warnings and errors. |
| `--threads 4` | Limits the CPU cores used. The default is all. |
| `--skill` | Prints the skill file for AI agents. |
| `--help` | Shows help. |
| `--version` | Shows the version. |

**Warp file.** Each line says where a moment is now and where it should go, in seconds.
This moves a hit from 2 s to 2.1 s and leaves the rest of a 20 second file in place:

```
2   2.1
4   4
20  20
```

## Volume

Stretching can make a loud song too loud, so it would distort. taut then turns the whole song down, just enough.
The balance stays the same. Quieter files keep their volume.

Use `--keep-level` to leave the volume alone. Do this if the audio will go through a limiter or compressor later,
or if you will mix it in a DAW like Ableton.

## Limits

- Tested from 0.8 to 1.25. At about 0.6 and slower, breath and cymbals can flutter.
- No pitch shifting. No real-time mode. Saves WAV only.

## Benchmarks

Average error against the original. Lower is better.

| Music and voice | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| 2% changes, both ways | **0.59** | 1.06 | 1.11 | 1.57 |
| 4% changes, both ways | **0.65** | 1.09 | 1.14 | 1.57 |
| Slower (0.8 speed) | **0.94** | 1.30 | 1.42 | 1.88 |
| Faster (1.25 speed) | **0.89** | 1.43 | 1.29 | 1.72 |

| Voices only | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| 2% changes, both ways | **0.74** | 1.08 | 1.18 | 1.38 |
| 4% changes, both ways | **0.50** | 1.11 | 1.24 | 1.36 |
| Slower (0.8 speed) | **0.76** | 1.27 | 1.53 | 1.89 |
| Faster (1.25 speed) | **0.88** | 1.31 | 1.35 | 1.43 |

Each number is the mean of nine measures, in dB. taut does not win every measure. All of them are below.

**Processing time**

A one-minute song takes about 0.15 seconds on a MacBook Air (M5). That is over 15 times faster than Rubber Band R3,
or 4 times on a single core. On a mono voice recording, it is about twice as fast.

**By speed**

<details>
<summary>2% changes, both ways</summary>

| 2% changes, both ways | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **1.90** | 2.02 | 2.05 | 2.37 |
| Fine detail (12 ms) | **0.77** | 1.03 | 1.09 | 1.85 |
| Mid detail (46 ms) | **0.30** | 0.60 | 0.63 | 1.55 |
| Tone (186 ms) | **0.96** | 1.77 | 1.69 | 2.19 |
| Attacks | **0.79** | 1.95 | 1.96 | 2.42 |
| Pre-echo | **0.10** | 1.38 | 1.30 | 2.05 |
| Harmonic gaps | **0.23** | 0.33 | 0.37 | 0.45 |
| Pulses | **0.25** | 0.35 | 0.63 | 0.80 |
| Metallic noise | **0.03** | 0.10 | 0.24 | 0.43 |
| Stereo | **0.00** | 0.01 | 0.01 | 0.38 |

</details>

<details>
<summary>4% changes, both ways</summary>

| 4% changes, both ways | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **1.94** | 2.06 | 2.09 | 2.38 |
| Fine detail (12 ms) | **0.84** | 1.07 | 1.15 | 1.85 |
| Mid detail (46 ms) | **0.35** | 0.63 | 0.67 | 1.56 |
| Tone (186 ms) | **1.17** | 1.91 | 1.76 | 2.24 |
| Attacks | **0.83** | 1.94 | 1.97 | 2.44 |
| Pre-echo | **0.09** | 1.31 | 1.30 | 2.02 |
| Harmonic gaps | **0.28** | 0.47 | 0.44 | 0.48 |
| Pulses | **0.27** | 0.35 | 0.66 | 0.80 |
| Metallic noise | **0.04** | 0.10 | 0.25 | 0.37 |
| Stereo | **0.00** | 0.01 | 0.01 | 0.36 |

</details>

<details>
<summary>Slower (0.8 speed)</summary>

| Slower (0.8 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **2.03** | 2.09 | 2.12 | 2.40 |
| Fine detail (12 ms) | **1.01** | 1.10 | 1.24 | 1.87 |
| Mid detail (46 ms) | **0.55** | 0.72 | 0.74 | 1.64 |
| Tone (186 ms) | **1.87** | 2.41 | 2.02 | 2.65 |
| Attacks | **0.88** | 2.15 | 2.21 | 2.63 |
| Pre-echo | **0.38** | 1.25 | 1.19 | 2.71 |
| Harmonic gaps | **0.94** | 1.27 | 1.61 | 1.32 |
| Pulses | 0.55 | **0.51** | 0.95 | 1.06 |
| Metallic noise | 0.26 | **0.20** | 0.68 | 0.62 |
| Stereo | **0.01** | **0.01** | **0.01** | 0.37 |

</details>

<details>
<summary>Faster (1.25 speed)</summary>

| Faster (1.25 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **2.03** | 2.12 | 2.18 | 2.41 |
| Fine detail (12 ms) | **1.02** | 1.20 | 1.36 | 1.91 |
| Mid detail (46 ms) | **0.60** | 0.90 | 0.97 | 1.67 |
| Tone (186 ms) | **1.96** | 2.69 | 2.36 | 2.70 |
| Attacks | **0.91** | 2.05 | 2.08 | 2.70 |
| Pre-echo | **0.09** | 1.26 | 1.15 | 2.39 |
| Harmonic gaps | 0.84 | 2.14 | **0.50** | 0.56 |
| Pulses | **0.39** | 0.44 | 0.68 | 0.72 |
| Metallic noise | 0.12 | **0.10** | 0.31 | 0.38 |
| Stereo | **0.01** | **0.01** | 0.02 | 0.37 |

</details>

**By content**

<details>
<summary>Club tracks (4 clips)</summary>

| Slower (0.8 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **2.30** | 2.34 | 2.40 | 2.75 |
| Fine detail (12 ms) | **1.23** | 1.34 | 1.55 | 2.37 |
| Mid detail (46 ms) | **0.63** | 0.78 | 0.86 | 2.08 |
| Tone (186 ms) | **2.47** | 2.93 | 2.58 | 3.44 |
| Attacks | **0.93** | 2.01 | 2.08 | 2.37 |
| Pre-echo | **0.72** | 1.55 | 1.46 | 2.24 |
| Harmonic gaps | 1.00 | **0.51** | 1.73 | 1.54 |
| Pulses | 0.86 | **0.77** | 1.76 | 1.95 |
| Metallic noise | 0.22 | **0.16** | 0.62 | 0.55 |
| Stereo | **0.01** | **0.01** | **0.01** | 0.51 |

| Faster (1.25 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **2.31** | 2.38 | 2.46 | 2.78 |
| Fine detail (12 ms) | **1.25** | 1.43 | 1.69 | 2.41 |
| Mid detail (46 ms) | **0.68** | 0.99 | 1.15 | 2.12 |
| Tone (186 ms) | **2.59** | 3.26 | 2.99 | 3.53 |
| Attacks | **1.02** | 1.90 | 1.91 | 2.53 |
| Pre-echo | **0.15** | 1.44 | 1.26 | 1.89 |
| Harmonic gaps | 0.95 | 1.14 | **0.31** | **0.31** |
| Pulses | **0.54** | 0.74 | 1.38 | 1.52 |
| Metallic noise | 0.11 | **0.07** | 0.17 | 0.19 |
| Stereo | **0.01** | **0.01** | 0.03 | 0.50 |

</details>

<details>
<summary>Drum loops (2)</summary>

| Slower (0.8 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **2.19** | 2.33 | 2.38 | 2.51 |
| Fine detail (12 ms) | **1.30** | 1.52 | 1.65 | 1.97 |
| Mid detail (46 ms) | **0.69** | 0.90 | 0.96 | 1.47 |
| Tone (186 ms) | **1.55** | 2.14 | 1.93 | 2.63 |
| Attacks | **0.76** | 2.03 | 2.05 | 2.63 |
| Pre-echo | **0.01** | 1.41 | 0.99 | 2.19 |
| Harmonic gaps | 0.34 | **0.33** | 1.01 | 0.90 |
| Pulses | 0.72 | **0.63** | 0.99 | 1.03 |
| Metallic noise | 0.17 | **0.16** | 0.40 | 0.50 |
| Stereo | 0.01 | **0.00** | 0.01 | 0.31 |

| Faster (1.25 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **2.17** | 2.45 | 2.53 | 2.49 |
| Fine detail (12 ms) | **1.32** | 1.76 | 1.89 | 1.96 |
| Mid detail (46 ms) | **0.77** | 1.14 | 1.26 | 1.49 |
| Tone (186 ms) | **1.49** | 2.28 | 2.09 | 2.55 |
| Attacks | **0.78** | 1.92 | 1.98 | 2.40 |
| Pre-echo | **0.03** | 1.92 | 1.62 | 2.59 |
| Harmonic gaps | 1.29 | 1.09 | **0.55** | 0.70 |
| Pulses | 0.85 | 0.87 | 0.73 | **0.51** |
| Metallic noise | 0.07 | **0.01** | 0.08 | 0.20 |
| Stereo | **0.01** | 0.02 | 0.02 | 0.23 |

</details>

<details>
<summary>Orchestra and strings (2)</summary>

| Slower (0.8 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | 2.04 | **2.00** | 2.05 | 2.40 |
| Fine detail (12 ms) | 0.94 | **0.90** | 1.11 | 1.99 |
| Mid detail (46 ms) | **0.64** | 0.78 | 0.76 | 1.90 |
| Tone (186 ms) | 2.35 | 2.97 | **2.31** | 2.96 |
| Harmonic gaps | 1.49 | **0.89** | 2.08 | 1.84 |
| Pulses | **0.01** | 0.06 | 0.03 | 0.04 |
| Metallic noise | 0.19 | **0.01** | 0.88 | 0.34 |
| Stereo | **0.00** | 0.01 | 0.02 | 0.34 |

| Faster (1.25 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | 2.01 | **1.99** | 2.09 | 2.46 |
| Fine detail (12 ms) | **0.95** | 0.99 | 1.22 | 2.05 |
| Mid detail (46 ms) | **0.65** | 0.99 | 0.99 | 1.87 |
| Tone (186 ms) | **2.55** | 3.26 | 2.68 | 3.01 |
| Harmonic gaps | **0.19** | 1.76 | 0.95 | 0.38 |
| Pulses | 0.07 | 0.06 | **0.04** | 0.05 |
| Metallic noise | **0.03** | 0.17 | 0.53 | 0.10 |
| Stereo | **0.01** | **0.01** | 0.03 | 0.37 |

</details>

<details>
<summary>Piano, keyboard and guitar (3)</summary>

| Slower (0.8 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **1.57** | 1.63 | 1.62 | 1.91 |
| Fine detail (12 ms) | **0.64** | 0.71 | 0.72 | 1.42 |
| Mid detail (46 ms) | **0.36** | 0.51 | 0.44 | 1.33 |
| Tone (186 ms) | **0.98** | 1.58 | 1.08 | 1.54 |
| Attacks | **0.94** | 2.26 | 2.15 | 2.74 |
| Pre-echo | **0.25** | 0.79 | 0.57 | 3.92 |
| Harmonic gaps | 0.93 | 3.48 | 1.63 | **0.77** |
| Pulses | **0.19** | 0.22 | 0.24 | 0.31 |
| Metallic noise | 0.54 | **0.50** | 0.89 | 1.28 |
| Stereo | **0.01** | **0.01** | **0.01** | 0.38 |

| Faster (1.25 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **1.56** | 1.62 | 1.62 | 1.90 |
| Fine detail (12 ms) | **0.64** | 0.75 | 0.75 | 1.48 |
| Mid detail (46 ms) | **0.39** | 0.63 | 0.56 | 1.40 |
| Tone (186 ms) | **1.05** | 1.86 | 1.47 | 1.64 |
| Attacks | **0.89** | 2.01 | 1.97 | 2.89 |
| Pre-echo | **0.07** | 0.93 | 1.06 | 3.27 |
| Harmonic gaps | 0.84 | 4.73 | **0.38** | 0.99 |
| Pulses | 0.12 | 0.11 | 0.14 | **0.10** |
| Metallic noise | 0.33 | **0.19** | 0.65 | 1.39 |
| Stereo | **0.01** | 0.02 | 0.03 | 0.41 |

</details>

<details>
<summary>Voices (2 recordings)</summary>

| 2% changes, both ways | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **1.67** | 2.13 | 2.12 | 2.23 |
| Fine detail (12 ms) | **0.52** | 0.83 | 0.89 | 0.83 |
| Mid detail (46 ms) | **0.23** | 0.51 | 0.55 | 0.53 |
| Tone (186 ms) | **0.19** | 1.84 | 1.89 | 1.67 |
| Attacks | **0.72** | 2.19 | 2.67 | 3.02 |
| Pre-echo | 2.78 | 1.30 | **1.09** | 2.06 |
| Harmonic gaps | 0.41 | 0.22 | **0.15** | 0.47 |
| Pulses | **0.09** | 0.59 | 1.05 | 1.45 |
| Metallic noise | **0.03** | 0.10 | 0.24 | 0.10 |

| 4% changes, both ways | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **1.54** | 2.19 | 2.22 | 2.23 |
| Fine detail (12 ms) | **0.42** | 0.87 | 0.94 | 0.84 |
| Mid detail (46 ms) | **0.17** | 0.55 | 0.60 | 0.54 |
| Tone (186 ms) | **0.27** | 1.95 | 1.94 | 1.75 |
| Attacks | **0.46** | 2.30 | 2.76 | 2.99 |
| Pre-echo | 1.21 | 1.21 | **1.08** | 1.85 |
| Harmonic gaps | 0.32 | 0.25 | **0.21** | 0.51 |
| Pulses | **0.11** | 0.56 | 1.18 | 1.47 |
| Metallic noise | **0.03** | 0.08 | 0.25 | 0.11 |

| Slower (0.8 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **1.66** | 2.20 | 2.21 | 2.26 |
| Fine detail (12 ms) | **0.59** | 0.90 | 1.01 | 0.88 |
| Mid detail (46 ms) | **0.39** | 0.62 | 0.68 | 0.62 |
| Tone (186 ms) | **1.38** | 2.41 | 2.25 | 2.38 |
| Attacks | **1.57** | 2.67 | 3.11 | 3.23 |
| Pre-echo | **0.26** | 1.02 | 0.76 | 3.39 |
| Harmonic gaps | **0.39** | 0.43 | 1.33 | 1.95 |
| Pulses | **0.34** | 0.98 | 1.76 | 1.94 |
| Metallic noise | 0.25 | **0.21** | 0.66 | 0.38 |

| Faster (1.25 speed) | taut | Ableton Complex Pro | Ableton Complex | Rubber Band R3 |
|---|---|---|---|---|
| Finest detail (3 ms) | **1.71** | 2.23 | 2.22 | 2.24 |
| Fine detail (12 ms) | **0.66** | 0.97 | 1.10 | 0.90 |
| Mid detail (46 ms) | **0.48** | 0.80 | 0.88 | 0.70 |
| Tone (186 ms) | **1.59** | 2.70 | 2.56 | 2.34 |
| Attacks | **0.93** | 2.56 | 2.95 | 3.36 |
| Pre-echo | 1.30 | 0.86 | **0.73** | 1.95 |
| Harmonic gaps | 0.76 | 1.33 | 0.61 | **0.35** |
| Pulses | 0.51 | **0.23** | 0.82 | 1.01 |
| Metallic noise | **0.02** | 0.06 | 0.30 | 0.06 |

</details>

<details>
<summary>Method</summary>

Scores are in dB, except stereo (0 to 1).
- Music and voice: 12 private clips joined into one file. taut ran in music mode.
- Voices only: two private recordings of one speaker, joined. taut ran in voice mode, which it picked by itself.
- Every engine stretched the same files.
- Attacks are found with taut's own detector. Clips without attacks do not count in those rows.
- Ableton Live 12.4.17. One warp segment. Formants 100, Envelope 128.
- Rubber Band 4.0.0 with `-3`. `--centre-focus` would improve its stereo score.

Run it on your own audio:

```sh
cargo build --release --bins --examples
bench/bench.py make bench/renders a.wav b.wav
bench/bench.py taut bench/renders 1.25 0.8
bench/bench.py score bench/renders
```

To add an engine, stretch `bench/renders/input.wav` and save it as `ENGINE_RATIO.wav` in that folder. Here 1.25 means 1.25 times as long.
`bench/live_sets.py bench/renders 1.25 0.8` writes Ableton Live 12 sets to export (macOS).
`bench/blind.py bench/renders listen/blind` builds a blind listening test.

</details>

## How it works

taut is a phase vocoder, with a separate method for solo voices.

- Attacks play at original speed. The sound around them absorbs the change.
- Long windows track tone. Short windows take over at attacks and in the highs.
- A second pass compares the result with the source and corrects it.
- Solo voices play as recorded, with tiny pieces skipped or repeated where you are least likely to hear it.
- All channels move together, so stereo and surround stay intact.

There is no third-party code. The FFT and the WAV, AIFF, FLAC, MP3 and M4A decoders are written from scratch.

## Agents

To use the `taut` cli: run `taut --skill`, or read [`skills/taut/SKILL.md`](skills/taut/SKILL.md)

To work on this codebase: [`AGENTS.md`](AGENTS.md).

## License

[MIT](LICENSE). Not affiliated with Ableton or Rubber Band.

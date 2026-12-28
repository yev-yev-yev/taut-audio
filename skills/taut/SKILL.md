---
name: taut
description: Change the length or tempo of audio without changing its pitch, using the taut command-line tool. Use when asked to time-stretch, slow down, speed up, change the BPM of, tempo-match, quantise, straighten, warp or fit audio to a length, to line a voice up with a video, or to find the tempo of a recording.
---

# taut

Changes how long audio lasts, never its pitch. It does not shift pitch, mix, cut or convert formats.

```sh
taut INPUT AMOUNT [OUTPUT.wav] [FLAGS]
taut INPUT --warp FILE [OUTPUT.wav] [FLAGS]
taut INPUT --info [--json]
```

## Steps

1. Check that it is there: `taut --version`, or use the path you were given. If it is missing, this
   file's repository builds it with `cargo build --release` as `target/release/taut`. Ask before
   installing anything.
2. Look at the file: `taut INPUT --info --json`
3. Run one command with `--json`. The defaults are right for most files.
4. Check the reply: `output_seconds` is right. If `gain_db` is below 0, the file was turned down; see Levels.

## Amount

| Form | Meaning | Example |
|---|---|---|
| `1.01` | speed: above 1 is faster and shorter | `taut in.wav 1.01` is 1% faster |
| `128bpm` | new tempo; the current one is detected | `taut in.wav 128bpm` |
| `0:30` or `30s` | exact length | `taut in.wav 0:30` |

Speeds from 0.05 to 20 are accepted.

## Flags

| Flag | What it does |
|---|---|
| `--info` | Shows length, tempo and type. Writes nothing. Takes no amount. |
| `--from 124` | Gives the current tempo instead of detecting it. Needs a tempo such as `128bpm`. |
| `--straighten` | Follows the beats and puts them on a steady grid. Needs a tempo. Not with `--from`. |
| `--warp FILE` | Moves moments to new times. Replaces the amount. |
| `--voice` | Uses the voice method, if a solo voice was not recognised. |
| `--music` | Uses the music method, if music was taken for a solo voice. |
| `--bits N` | 16, 24 or 32. Default 32-bit float. |
| `--keep-level` | Never turns the result down. See Levels. |
| `--force` | Replaces an existing output file. |
| `--json` | Prints the result as one JSON object. |
| `--quiet` | Prints only warnings and errors. |
| `--threads N` | Limits CPU cores. Default all. The result is the same for any number. |
| `--` | What follows is a file name, even if it starts with a dash. |
| `--skill` | Prints this file, for the installed version. |
| `--help`, `--version` | |

## Examples

| Goal | Command |
|---|---|
| 10% faster | `taut in.wav 1.1 out.wav` |
| 10% slower | `taut in.wav 0.9 out.wav` |
| 10% longer | `taut in.wav 0.9090909 out.wav` (speed is 1 / 1.1) |
| Match a 128 BPM track | `taut loop.wav 128bpm out.wav` |
| Same, source known to be 124 | `taut loop.wav 128bpm out.wav --from 124` |
| Live drums onto a 120 BPM grid | `taut drums.wav 120bpm out.wav --straighten` |
| Fit a 32 second bed to a 30 second advert | `taut bed.wav 30s out.wav` |
| Tighten a voiceover | `taut voice.wav 1.04 out.wav` |
| Line words up with a video | `taut voice.wav --warp times.txt out.wav` |
| 24-bit file | `taut in.wav 1.02 out.wav --bits 24` |
| Stems for a mix | `taut stem.wav 1.02 out.wav --keep-level`, the same for each |
| Tempo only | `taut in.wav --info --json`, then read `bpm` |

## Warp files

One `FROM TO` pair per line, in seconds or `m:ss`: where a moment is, and where it should go.
`#` starts a comment. Both columns must increase.

```
2   2.1    # move a hit from 2 s to 2.1 s
4   4
20  20     # the end of a 20 second file
```

- The start stays at 0 unless a line moves it.
- **The last section's rate carries on to the end.** To leave the rest alone, pin the end, as above.
- The speed between two lines is the difference in FROM over the difference in TO. Check it before running.

## Recommendations

- **Change as little as you can.** It is tested from speed 0.8 to 1.25. At about 0.6 and slower, breath
  and cymbals can flutter; say so.
- **Voices:** stay within about 5% if you can. 12% is audible on some words.
- **Do not cut a sentence into pieces and stretch each one.** The joins are heard. Stretch it in one
  run, with `--warp` if parts need different speeds.
- **To make a voice fit, squeeze the gaps, not the words.** Keep words near their own speed and
  gaps under about 2x. Let a word land a few hundredths of a second off rather than rush it.
- **Stretch the original once.** Stretching a stretched file adds up the damage. To try another speed, go
  back to the original.
- **Stretch before** adding reverb, limiting or converting to MP3, where you have the choice.
- **Files that belong together**, such as stems: give all of them the same speed or warp file, and the same
  `--voice` or `--music`, with `--keep-level`. Do not use a bare tempo, which is detected for each file.

## Easy to get wrong

- `128` alone is a speed, and is refused. A tempo needs `bpm`; a length needs `:` or `s`.
- If `tempo_steady` is false, a plain tempo change keeps the drift. Add `--straighten` to remove it.
- Tempo detection can be off by a factor of two. If `bpm` looks like half or double what the user
  says, pass `--from`.
- `bpm` is null when no beat is found, as with speech. Use a speed or a length.
- Without an output name, the file goes beside the input, as `in-1.01.wav`, or `in-1.01-2.wav` if that is
  taken. Read `output` in the reply for the real name.
- A named output that exists is not replaced without `--force`. The input is never overwritten.
- Output is always WAV, so its name must end in `.wav`. Input can be WAV, AIFF, FLAC, MP3
  or M4A. Anything else needs `ffmpeg`.
- Sounds may move by up to about 0.02 seconds. This does not add up, and the length is exact.

## Levels

Stretching can push a loud file past full scale, where it would distort. By default taut turns the whole
file down just enough, and `gain_db` says by how much. Quieter files keep their level.

With `--keep-level` the volume is left alone. In 32-bit float nothing is lost, but turn the file down before
playing or converting it if `true_peak_db` is above 0. In 16 or 24 bits it is distorted for good.

Use `--keep-level`, with the default 32-bit output, when:

- the audio will go through a limiter, compressor or mastering later, which will handle the peaks and
  reacts differently to a quieter input
- it will be mixed in a DAW
- it is one of several stems, or a piece that will be joined to others, or their balance changes

## Voice

Solo speech and singing are recognised (`"mode":"voice"`). Very short clips can be missed. If the user
says the file is a lone voice and mode is `music`, add `--voice`. If it is a full mix and mode is
`voice`, add `--music`.

## Replies

`--json` prints one object on stdout; warnings and errors go to stderr. It never asks questions.
A stretch, then `--info`. `ratio` is output length over input length:

```json
{"output":"out.wav","input_seconds":20.000,"output_seconds":25.000,"ratio":1.250000,"channels":2,"sample_rate":44100,"mode":"music","transients":68,"true_peak_db":-1.20,"gain_db":0.00}
{"input":"in.wav","seconds":20.000,"channels":2,"sample_rate":44100,"transients":68,"mode":"music","voice_score":0.012,"bpm":120.00,"tempo_steady":true}
```

Exit status: 0 done, 1 the job failed (unreadable file, output exists), 2 the command line is wrong.

#!/usr/bin/env python3
"""Score any time-stretcher against taut on the same material.

  bench.py make DIR CLIP...   join clips (up to 12 s each) into DIR/input.wav
  bench.py taut DIR RATIO...  stretch DIR/input.wav with taut into DIR/taut_<ratio>.wav
  bench.py score DIR          score every DIR/<engine>_<ratio>.wav, lower is better
  bench.py table DIR "NAME=clip,clip" ...
                              Markdown tables of the last scores, one per group of clips

Needs ffmpeg, and: cargo build --release --bins --examples
"""
import array, json, pathlib, re, subprocess, sys, tempfile

RATE, CLICK, GAP, LONGEST = 44100, 22050, 44100, 12 * 44100
BIN = pathlib.Path(__file__).resolve().parent.parent / "target" / "release"
COLUMNS = ["128", "512", "2048", "8192", "attack", "hiss", "gaps", "pulses", "preecho", "stereo"]


def load(path):
    cmd = ["ffmpeg", "-v", "error", "-i", str(path), "-map", "0:a:0", "-ac", "2", "-ar", str(RATE), "-f", "f32le", "-"]
    return array.array("f", subprocess.run(cmd, check=True, stdout=subprocess.PIPE).stdout)


def save(path, x):
    cmd = ["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(RATE), "-ac", "2", "-i", "-", "-c:a", "pcm_f32le", str(path)]
    subprocess.run(cmd, check=True, input=x.tobytes())


def make(folder, clips):
    folder.mkdir(parents=True, exist_ok=True)
    out = array.array("f", bytes(8 * (CLICK + GAP)))
    out[2 * CLICK] = out[2 * CLICK + 1] = 0.9
    parts = []
    for clip in clips:
        x = load(clip)[: 2 * LONGEST]
        peak = max(map(abs, x), default=0)
        if not peak:
            print(f"{clip}: silent, skipped", file=sys.stderr)
            continue
        stem = name = pathlib.Path(clip).stem
        names, copy = [p[0] for p in parts], 1
        while name in names:
            copy += 1
            name = f"{stem}-{copy}"
        parts.append([name, len(out) // 2, len(x) // 2])
        # Headroom, so no engine is judged on how it clips.
        out.extend(v * 0.4 / peak for v in x)
        out.extend(array.array("f", bytes(8 * GAP)))
    save(folder / "input.wav", out)
    (folder / "parts.json").write_text(json.dumps(parts))
    print(f"{folder / 'input.wav'}: {len(out) / 2 / RATE:.1f} s, {len(parts)} clips")


def taut(folder, ratios):
    for ratio in ratios:
        out = folder / f"taut_{ratio}.wav"
        subprocess.run([BIN / "taut", folder / "input.wav", repr(1 / ratio), out, "--force", "--quiet", "--keep-level"], check=True)


def mean(scores):
    known = [s for s in scores if s is not None]
    return sum(known) / len(known) if known else float("nan")


def score(folder):
    parts = json.loads((folder / "parts.json").read_text())
    source = load(folder / "input.wav")
    table = {}
    with tempfile.TemporaryDirectory() as tmp:
        a, b = pathlib.Path(tmp) / "a.wav", pathlib.Path(tmp) / "b.wav"
        for path in sorted(folder.glob("*_*.wav")):
            m = re.fullmatch(r"(.+)_([0-9.]+)", path.stem)
            if not m:
                continue
            engine, ratio = m[1], float(m[2])
            x = load(path)
            head = x[: int(4 * CLICK * ratio)]
            peak = max(map(abs, head), default=0)
            if peak < 0.01:
                print(f"{path.name}: no sync click found at the start, skipped")
                continue
            click = max(range(len(head)), key=lambda i: abs(head[i])) // 2
            shift = click - round(CLICK * ratio)
            loud = {}
            for name, start, length in parts:
                lo = round(start * ratio) + shift
                y = x[2 * max(lo, 0) : 2 * (lo + round(length * ratio))]
                s = source[2 * start : 2 * (start + length)]
                gain = (sum(v * v for v in s) / len(s) / max(sum(v * v for v in y) / max(len(y), 1), 1e-12)) ** 0.5
                save(a, s)
                save(b, array.array("f", (v * gain for v in y)))
                r = subprocess.run([BIN / "examples" / "eval", a, b, str(ratio)], check=True, capture_output=True, text=True)
                j = subprocess.run([BIN / "examples" / "judge", "real", a, b, str(ratio)], check=True, capture_output=True, text=True)
                # How far each property moved from the source, whichever way.
                moved = [abs(float(v)) for v in re.findall(r"=(\S+)", j.stdout)]
                # NaN marks a measure that does not apply, such as attacks in a clip without any.
                loud[name] = [None if v != v else v for v in [float(v) for v in r.stdout.split()] + moved]
            table[ratio, engine] = loud
            print(f"scored {path.name} (offset {1000 * shift / RATE:+.1f} ms)", file=sys.stderr)
    saved = [[ratio, engine, clips] for (ratio, engine), clips in table.items()]
    (folder / "scores.json").write_text(json.dumps(saved))
    for ratio in sorted({k[0] for k in table}):
        rows = {e: v for (r, e), v in table.items() if r == ratio}
        print(f"\nratio {ratio}, mean error (dB, except stereo)\n{'':18}" + "".join(f"{c:>8}" for c in COLUMNS))
        for engine, clips in sorted(rows.items(), key=lambda kv: sum(v or 0 for c in kv[1].values() for v in c)):
            means = [mean(c[i] for c in clips.values()) for i in range(len(COLUMNS))]
            print(f"{engine:18}" + "".join(f"{m:8.3f}" for m in means))
        print(f"\n2048-window error per clip\n{'':18}" + "".join(f"{n[:7]:>8}" for n, *_ in parts))
        for engine, clips in rows.items():
            print(f"{engine:18}" + "".join(f"{clips[n][2]:8.3f}" for n, *_ in parts))


def tables(folder, groups):
    saved = {(e, r): clips for r, e, clips in json.loads((folder / "scores.json").read_text())}
    engines = sorted({e for e, _ in saved}, key=lambda e: (e != "taut", e))
    ratios = sorted({r for _, r in saved}, reverse=True)
    for group in groups:
        name, clips = group.split("=")
        clips = clips.split(",")
        print(f"\n#### {name}\n\n| {' / '.join(f'{r:g}x' for r in ratios)} | " + " | ".join(engines) + " |")
        print("|---" * (len(engines) + 1) + "|")
        for i, column in enumerate(COLUMNS):
            cells = {e: [] for e in engines}
            for r in ratios:
                means = {e: f"{mean(saved[e, r][c][i] for c in clips):.2f}" for e in engines}
                best = min(means.values(), key=float)
                for e in engines:
                    cells[e].append(f"**{means[e]}**" if means[e] == best else means[e])
            print(f"| {column} | " + " | ".join(" / ".join(cells[e]) for e in engines) + " |")


if __name__ == "__main__":
    if len(sys.argv) > 3 and sys.argv[1] == "make":
        make(pathlib.Path(sys.argv[2]), sys.argv[3:])
    elif len(sys.argv) == 3 and sys.argv[1] == "score":
        score(pathlib.Path(sys.argv[2]))
    elif len(sys.argv) > 3 and sys.argv[1] == "taut":
        taut(pathlib.Path(sys.argv[2]), [float(r) for r in sys.argv[3:]])
    elif len(sys.argv) > 3 and sys.argv[1] == "table":
        tables(pathlib.Path(sys.argv[2]), sys.argv[3:])
    else:
        sys.exit(__doc__)

#!/usr/bin/env python3
"""blind.py DIR OUT [RATIO...]: builds OUT/index.html, a blind listening test of the renders in DIR.

Every DIR/<engine>_<ratio>.wav is cut into clips, matched in level and given an anonymous name.
A render named <engine>@<clip>_<ratio>.wav competes on that clip only.
"""
import array, json, pathlib, random, re, subprocess, sys

RATE = 44100
PAGE = pathlib.Path(__file__).with_name("blind.html")


def load(path):
    cmd = ["ffmpeg", "-v", "error", "-i", str(path), "-ac", "2", "-ar", str(RATE), "-f", "f32le", "-"]
    return array.array("f", subprocess.run(cmd, check=True, stdout=subprocess.PIPE).stdout)


def save(path, x):
    cmd = ["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(RATE), "-ac", "2", "-i", "-", "-c:a", "pcm_s24le", str(path)]
    subprocess.run(cmd, check=True, input=x.tobytes())


def level(x):
    return (sum(v * v for v in x) / max(len(x), 1)) ** 0.5


def main(folder, out, only_ratios=()):
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("*.wav"):
        old.unlink()
    parts = json.loads((folder / "parts.json").read_text())
    source = load(folder / "input.wav")
    renders = {}
    for path in folder.glob("*_*.wav"):
        if m := re.fullmatch(r"([^@]+)(?:@(.+))?_([0-9.]+)", path.stem):
            if only_ratios and float(m[3]) not in only_ratios:
                continue
            renders[m[1], m[2], float(m[3])] = load(path)
    trials, serial = [], list(range(1000, 10000))
    random.shuffle(serial)
    for ratio in sorted({k[2] for k in renders}):
        for name, start, length in parts:
            original = source[2 * start : 2 * (start + length)]
            goal = level(original)
            save(out / f"{name}.wav", original)
            choices = []
            for (engine, only, r), x in renders.items():
                if r != ratio or only not in (None, name):
                    continue
                y = x[2 * round(start * r) : 2 * round((start + length) * r)]
                gain = goal / max(level(y), 1e-9)
                file = f"{serial.pop()}.wav"
                save(out / file, array.array("f", (v * gain for v in y)))
                choices.append({"file": file, "engine": engine})
            random.shuffle(choices)
            trials.append({"clip": name, "ratio": ratio, "original": f"{name}.wav", "choices": choices})
    random.shuffle(trials)
    data = json.dumps(trials).replace("<", "\\u003c")
    (out / "index.html").write_text(PAGE.read_text().replace("/*TRIALS*/[]", data))
    print(f"{out / 'index.html'}: {len(trials)} rounds")


if __name__ == "__main__":
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    main(pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), [float(r) for r in sys.argv[3:]])

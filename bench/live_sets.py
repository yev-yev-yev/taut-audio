#!/usr/bin/env python3
"""live_sets.py DIR [RATIO...]: writes Ableton Live 12 sets that warp DIR/input.wav, one per mode and ratio.

Export each at full length, 44.1 kHz, no normalising, as DIR/<set name>.wav.
"""
import glob, gzip, pathlib, re, sys

TEMPLATE = "/Applications/Ableton Live 12*.app/Contents/App-Resources/Core Library/Lessons/Sets/Driver Error Compensation.als"
MODES = {"complex": 4, "complexpro": 6}
CLIP_BPM = 120


def put(xml, tag, value, count=1):
    xml, n = re.subn(rf'<{tag} Value="[^"]*" />', lambda _: f'<{tag} Value="{value}" />', xml, count=count)
    assert n, f"{tag} not found"
    return xml


def frames(path):
    data = path.read_bytes()
    pos, align = 12, 0
    while pos + 8 <= len(data):
        size = int.from_bytes(data[pos + 4 : pos + 8], "little")
        if data[pos : pos + 4] == b"fmt ":
            align = int.from_bytes(data[pos + 20 : pos + 22], "little")
        if data[pos : pos + 4] == b"data":
            return size // align
        pos += 8 + size + size % 2
    raise ValueError("no audio in " + str(path))


def main(folder, ratios):
    folder = folder.resolve()
    audio = folder / "input.wav"
    length = frames(audio)
    beats = length / 44100 * CLIP_BPM / 60
    base = gzip.open(glob.glob(TEMPLATE)[0]).read().decode()
    tracks = list(re.finditer(r"\t*<AudioTrack Id=.*?</AudioTrack>\n", base, re.S))
    base = base.replace(tracks[1][0], "")
    out = folder / "live"
    out.mkdir(exist_ok=True)
    for mode, number in MODES.items():
        for ratio in ratios:
            xml = base
            start, end = xml.index("<AudioClip "), xml.index("</AudioClip>")
            clip = xml[start:end]
            for tag, value in {
                "CurrentEnd": beats, "LoopEnd": beats, "OutMarker": beats, "HiddenLoopEnd": beats, "Name": "input",
                "IsWarped": "true", "WarpMode": number, "RelativePathType": 1, "RelativePath": "../input.wav", "Path": audio,
                "Type": 1, "LivePackName": "", "LivePackId": "", "OriginalFileSize": audio.stat().st_size, "OriginalCrc": 0,
                "LastModDate": int(audio.stat().st_mtime), "DefaultDuration": length, "Fade": "false",
            }.items():
                clip = put(clip, tag, value)
            xml = xml[:start] + clip + xml[end:]
            track = re.search(r"<AudioTrack Id=.*?</AudioTrack>", xml, re.S)[0]
            fixed = track.replace("AudioOut/External/M0", "AudioOut/Main")
            fixed = re.sub(r'(<Volume>\s*<LomId Value="0" />\s*<Manual Value=)"[^"]*"', r'\1"1"', fixed)
            xml = xml.replace(track, fixed)
            tempo = CLIP_BPM / ratio
            xml = re.sub(r'(<Tempo>\s*<LomId Value="0" />\s*<Manual Value=)"[^"]*"', rf'\1"{tempo!r}"', xml)
            target = re.search(r'<Tempo>.*?<AutomationTarget Id="(\d+)"', xml, re.S)[1]
            xml, n = re.subn(rf'(<PointeeId Value="{target}" />.*?<FloatEvent Id="\d+" Time="[^"]*" Value=)"[^"]*"', rf'\1"{tempo!r}"', xml, count=1, flags=re.S)
            assert n == 1
            at = xml.index("<Transport>")
            tail = put(put(put(xml[at:], "LoopOn", "false"), "LoopStart", 0), "LoopLength", beats)
            tail = put(put(tail, "AnchorTime", 0), "OtherTime", beats)
            path = out / f"{mode}_{ratio}.als"
            path.write_bytes(gzip.compress((xml[:at] + tail).encode()))
            print(path, f"{tempo:.3f} BPM")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    main(pathlib.Path(sys.argv[1]), [float(r) for r in sys.argv[2:]] or [1.25, 0.8])

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;
use taut::stretch::{Config, stretch};
use taut::timemap::TimeMap;
use taut::wav::{self, Audio, Depth};

// Unlike `println!`, these survive a closed pipe.
macro_rules! say {
    ($($t:tt)*) => {{ let _ = writeln!(std::io::stdout(), $($t)*); }};
}
macro_rules! warn {
    ($($t:tt)*) => {{ let _ = writeln!(std::io::stderr(), $($t)*); }};
}

const HELP: &str = "\
taut - change the speed of audio, not its pitch

  taut song.wav 1.01            1% faster
  taut song.wav 0.99            1% slower
  taut song.wav 128bpm          to 128 BPM; the current tempo is detected
  taut song.wav 0:30            to exactly 30 seconds
  taut song.wav 1.01 new.wav    choose the output name

The output is named for you, like song-1.01.wav. No options are needed.

USEFUL FLAGS
  --info          show length, tempo and type, and change nothing
  --from BPM      the current tempo, if it is detected wrong
  --straighten    with a tempo: also even out a tempo that drifts

ALL OTHER FLAGS
  --voice         treat it as a solo voice, if that is not noticed
  --music         treat it as music, if it is mistaken for a solo voice
  --bits N        16, 24 or 32; default 32 (float)
  --warp FILE     instead of a speed: move moments to new times.
                  One \"FROM TO\" pair per line, in seconds or m:ss
  --keep-level    leave the volume alone, e.g. to use a limiter later; by default
                  a result that is too loud is turned down just enough
  --force         replace the output file if it exists
  --json          print the result as JSON
  --quiet         print only warnings and errors
  --threads N     default: all cores
  --skill         print instructions for AI agents
  --help, --version

Exit status: 0 done, 1 the job failed, 2 the command line is wrong.
Reads WAV, AIFF, FLAC, MP3 and M4A. The rest needs ffmpeg.
";

const STEADY: f64 = 0.7;
/// Solo voices measure 0.17 and up; full mixes stay under 0.07.
const SOLO_VOICE: f32 = 0.15;

struct Args {
    input: PathBuf,
    output: Option<PathBuf>,
    /// Describes the change in automatic output names.
    label: String,
    how: How,
    depth: Depth,
    /// Overrides the automatic choice.
    voice: Option<bool>,
    threads: Option<usize>,
    force: bool,
    quiet: bool,
    json: bool,
    /// Leave audio over full scale as it is.
    keep_level: bool,
}

enum How {
    Ratio(f64),
    /// Detect the tempo, then change it to this one.
    Bpm(f64),
    /// Track the beats and move them onto a grid at this tempo.
    Straighten(f64),
    Info,
    Duration(f64),
    Markers(Vec<(f64, f64)>),
}

fn positive(s: &str, what: &str) -> Result<f64, String> {
    s.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0).ok_or_else(|| format!("{what} must be a positive number, not \"{s}\""))
}

fn time(s: &str) -> Result<f64, String> {
    let mut total = 0.0;
    for part in s.split(':') {
        let v: f64 = part.parse().ok().filter(|v: &f64| v.is_finite() && *v >= 0.0).ok_or_else(|| format!("bad time \"{s}\""))?;
        total = total * 60.0 + v;
    }
    Ok(total)
}

fn text(v: OsString) -> Result<String, String> {
    v.into_string().map_err(|v| format!("\"{}\" is not valid text", v.display()))
}

/// A speed (1.01), a tempo (128bpm) or a length (0:30, 30s).
fn amount(s: &str) -> Result<How, String> {
    let low = s.to_ascii_lowercase();
    if let Some(bpm) = low.strip_suffix("bpm") {
        return Ok(How::Bpm(positive(bpm.trim(), "tempo")?));
    }
    if low.contains(':') || low.ends_with('s') {
        return match time(low.strip_suffix('s').unwrap_or(&low))? {
            t if t > 0.0 => Ok(How::Duration(t)),
            _ => Err("the length must be more than zero".into()),
        };
    }
    match low.strip_suffix('x').unwrap_or(&low).parse::<f64>() {
        Ok(v) if (0.05..=20.0).contains(&v) => Ok(How::Ratio(1.0 / v)),
        Ok(v) if v > 20.0 => Err(format!("a speed of {s} is too fast; for a tempo, write {s}bpm")),
        Ok(_) => Err(format!("a speed of {s} is too slow; 1 is the original speed")),
        Err(_) => Err(format!("\"{s}\" is not a speed (1.01), a tempo (128bpm) or a length (0:30)")),
    }
}

fn warp_file(path: &Path) -> Result<Vec<(f64, f64)>, String> {
    let show = path.display();
    let text = std::fs::read_to_string(path).map_err(|e| format!("{show}: {e}"))?;
    let mut points = Vec::new();
    for (n, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let times: Vec<&str> = line.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).collect();
        let [from, to] = times[..] else {
            return Err(format!("{show}:{}: expected two times, \"FROM TO\"", n + 1));
        };
        let at = |t| time(t).map_err(|e| format!("{show}:{}: {e}", n + 1));
        points.push((at(from)?, at(to)?));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    match points.first() {
        None => return Err(format!("{show} has no times in it")),
        Some(first) if first.0 > 0.0 => points.insert(0, (0.0, 0.0)),
        _ => {}
    }
    Ok(points)
}

fn parse(mut argv: impl Iterator<Item = OsString>) -> Result<Args, String> {
    let mut plain = Vec::new();
    let (mut warp, mut from, mut threads, mut voice) = (None, None, None, None);
    let mut keep_level = false;
    let (mut info, mut straighten, mut force, mut json, mut quiet, mut only_files) = (false, false, false, false, false, false);
    let mut depth = Depth::Float32;
    let mut stretch_only = None;
    let mut label = String::from("warped");
    while let Some(arg) = argv.next() {
        if only_files || !arg.as_encoded_bytes().starts_with(b"-") {
            plain.push(arg);
            continue;
        }
        let arg = text(arg)?;
        let (a, mut attached) = match arg.split_once('=') {
            Some((k, v)) => (k, Some(OsString::from(v))),
            None => (arg.as_str(), None),
        };
        let mut raw = || attached.take().or_else(|| argv.next()).ok_or_else(|| format!("{a} needs a value"));
        if matches!(a, "--warp" | "--from" | "--straighten" | "--voice" | "--music" | "--bits" | "--keep-level" | "--force") {
            stretch_only = Some(a.to_string());
        }
        match a {
            "--" => only_files = true,
            "--warp" => warp = Some(PathBuf::from(raw()?)),
            "--from" => {
                let v = text(raw()?)?.to_ascii_lowercase();
                from = Some(positive(v.trim_end_matches("bpm"), "tempo")?);
            }
            "--straighten" => straighten = true,
            "--voice" | "--music" => {
                let v = a == "--voice";
                if voice.replace(v) == Some(!v) {
                    return Err("use only one of --voice and --music".into());
                }
            }
            "--bits" => {
                depth = match text(raw()?)?.as_str() {
                    "16" => Depth::Int16,
                    "24" => Depth::Int24,
                    "32" => Depth::Float32,
                    v => return Err(format!("--bits must be 16, 24 or 32, not {v}")),
                }
            }
            "--threads" => threads = Some(text(raw()?)?.parse().ok().filter(|&n: &usize| n > 0).ok_or("--threads must be 1 or more")?),
            "--info" => info = true,
            "--keep-level" => keep_level = true,
            "--force" => force = true,
            "--json" => json = true,
            "--quiet" => quiet = true,
            _ => return Err(format!("unknown option {a} (try --help)")),
        }
        if attached.is_some() {
            return Err(format!("{a} does not take a value"));
        }
    }
    let mut plain = plain.into_iter();
    let input = PathBuf::from(plain.next().ok_or("no input file (try --help)")?);
    let how = if info {
        if let Some(a) = stretch_only {
            return Err(format!("{a} does nothing with --info, which only reads the file"));
        }
        How::Info
    } else if let Some(file) = &warp {
        How::Markers(warp_file(file)?)
    } else {
        let asked = text(plain.next().ok_or("say how much, e.g. 1.01 for 1% faster, 128bpm or 0:30")?)?;
        label = asked.to_ascii_lowercase().replace(' ', "").replace(':', "m");
        amount(&asked)?
    };
    let how = match (how, from, straighten) {
        (How::Bpm(_), Some(_), true) => return Err("--straighten finds the tempo itself, so leave out --from".into()),
        (How::Bpm(to), Some(from), _) => How::Ratio(from / to),
        (How::Bpm(to), None, true) => How::Straighten(to),
        (_, Some(_), _) => return Err("--from needs a tempo to change to, e.g. 128bpm".into()),
        (_, _, true) => return Err("--straighten needs a tempo, e.g. 128bpm".into()),
        (how, ..) => how,
    };
    let output = if info { None } else { plain.next().map(PathBuf::from) };
    if let Some(extra) = plain.next() {
        return Err(format!("unexpected \"{}\"", extra.display()));
    }
    if output.as_ref().and_then(|o| o.extension()).is_some_and(|e| !e.eq_ignore_ascii_case("wav")) {
        return Err("output is always WAV, so its name must end in .wav".into());
    }
    Ok(Args { input, output, label, how, depth, voice, threads, force, quiet: quiet || json, json, keep_level })
}

fn audio((rate, channels): (u32, Vec<Vec<f32>>)) -> Result<Audio, String> {
    let speakers = match channels.len() {
        3 => Some(0x7),
        4 => Some(0x33),
        5 => Some(0x37),
        6 => Some(0x3F),
        7 => Some(0x70F),
        8 => Some(0x63F),
        _ => None,
    };
    Audio { rate, channels, speakers }.checked().map_err(|e| e.to_string())
}

fn read(bytes: &[u8]) -> Result<Audio, String> {
    let needs_ffmpeg = "reading this format needs ffmpeg on the PATH";
    match bytes {
        [b'R', b'I', b'F', b'F', ..] => wav::parse(bytes).map_err(|e| e.to_string()),
        [b'F', b'O', b'R', b'M', ..] => audio(taut::aiff::decode(bytes)?).map(|a| Audio { speakers: None, ..a }),
        [b'f', b'L', b'a', b'C', ..] => audio(taut::flac::decode(bytes)?),
        [b'I', b'D', b'3', ..] => audio(taut::flac::decode(bytes).or_else(|_| taut::mp3::decode(bytes)).map_err(|_| needs_ffmpeg)?),
        [0xFF, b, ..] if b & 0xE6 == 0xE2 => audio(taut::mp3::decode(bytes)?),
        [0xFF, b, ..] if b & 0xF6 == 0xF0 => audio(taut::m4a::decode(bytes)?),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => audio(taut::m4a::decode(bytes)?),
        _ => Err(needs_ffmpeg.into()),
    }
}

fn load(path: &Path) -> Result<Audio, String> {
    let show = path.display();
    let bytes = std::fs::read(path).map_err(|e| format!("{show}: {e}"))?;
    let direct = read(&bytes);
    if direct.is_ok() {
        return direct;
    }
    #[cfg(target_os = "macos")]
    if let Ok(found) = taut::system::decode(path) {
        return audio(found).map_err(|e| format!("{show}: {e}"));
    }
    let mut url = OsString::from("file:");
    url.push(path);
    let run = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(url)
        .args(["-map", "0:a:0", "-c:a", "pcm_f32le", "-f", "wav", "-"])
        .stderr(Stdio::piped())
        .output();
    match run {
        Ok(o) if o.status.success() => wav::parse(&o.stdout).map_err(|e| format!("{show}: {e}")),
        Ok(o) => Err(format!("{show}: ffmpeg could not read it: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(_) => Err(format!("{show}: {}", direct.err().unwrap())),
    }
}

/// A JSON string literal.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if (c as u32) < 32 => out += &format!("\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

fn info(input: &Path, json: bool, threads: usize) -> Result<(), String> {
    let src = load(input)?;
    let secs = src.len() as f64 / src.rate as f64;
    let voicing = taut::cycle::voicing(&src.channels, src.rate);
    let attacks = taut::onset::detect(&src.channels, src.rate, 1.0, threads).len();
    let tempo = taut::tempo::detect(&src.channels, src.rate, threads);
    if json {
        let (bpm, steady) = tempo.map_or(("null".into(), false), |t| (format!("{:.2}", t.bpm), t.steadiness >= STEADY));
        say!(
            "{{\"input\":{},\"seconds\":{secs:.3},\"channels\":{},\"sample_rate\":{},\"transients\":{attacks},\"mode\":\"{}\",\"voice_score\":{voicing:.3},\"bpm\":{bpm},\"tempo_steady\":{steady}}}",
            quote(&input.to_string_lossy()),
            src.channels.len(),
            src.rate,
            if voicing > SOLO_VOICE { "voice" } else { "music" },
        );
        return Ok(());
    }
    let kind = if voicing > SOLO_VOICE { "solo voice" } else { "music" };
    say!("length  {secs:.2} s\nformat  {} ch, {} Hz\ntype    {kind}", src.channels.len(), src.rate);
    match tempo {
        Some(t) if t.steadiness >= STEADY => say!("tempo   {:.2} BPM", t.bpm),
        Some(t) if voicing <= SOLO_VOICE => say!("tempo   about {:.0} BPM, drifts", t.bpm),
        _ => say!("tempo   none found"),
    }
    Ok(())
}

/// `song-1.01.wav` beside the input, or `song-1.01-2.wav` and so on if that is taken.
fn free_name(input: &Path, label: &str, replace: bool) -> PathBuf {
    let name = |end: String| {
        let mut name = input.file_stem().unwrap_or_default().to_os_string();
        name.push(format!("-{label}{end}.wav"));
        input.with_file_name(name)
    };
    let first = name(String::new());
    if replace || !first.exists() {
        return first;
    }
    (2..).map(|n| name(format!("-{n}"))).find(|p| !p.exists()).unwrap()
}

fn run(args: Args) -> Result<(), String> {
    let threads = args.threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
    if let How::Info = args.how {
        return info(&args.input, args.json, threads);
    }
    let output = args.output.unwrap_or_else(|| free_name(&args.input, &args.label, args.force));
    if output.exists() {
        let same = |p: &Path| p.canonicalize().ok();
        if same(&output) == same(&args.input) {
            return Err("output would overwrite the input".into());
        }
        if !args.force {
            return Err(format!("{} already exists (use --force to replace it)", output.display()));
        }
    }
    wav::check(&output).map_err(|e| format!("cannot write {}: {e}", output.display()))?;
    let began = Instant::now();
    let src = load(&args.input)?;
    if src.is_empty() {
        return Err("the input has no audio in it".into());
    }
    let rate = src.rate as f64;
    if !(8000..=384_000).contains(&src.rate) {
        return Err(format!("unsupported sample rate {} Hz", src.rate));
    }
    let map = match args.how {
        How::Ratio(r) => TimeMap::linear(r),
        How::Bpm(to) => {
            let t = taut::tempo::detect(&src.channels, src.rate, threads).ok_or("no clear tempo found; give the current one with --from")?;
            if t.steadiness < STEADY {
                warn!("warning: the tempo drifts, so the result will too; add --straighten to even it out");
            }
            if !args.quiet {
                say!("detected {:.2} BPM (if that is wrong, add --from BPM)", t.bpm);
            }
            TimeMap::linear(t.bpm / to)
        }
        How::Straighten(to) => {
            let b = taut::tempo::track(&src.channels, src.rate, threads).ok_or("no clear beat found")?;
            if !args.quiet {
                let varies = if b.tempo.steadiness < STEADY { " (varies)" } else { "" };
                say!("{} beats at {:.2} BPM{varies}, {} tempo changes", b.times.len(), b.tempo.bpm, b.knots.len() - 2);
            }
            TimeMap::new(b.markers(to).iter().map(|p| (p.0 * rate, p.1 * rate)).collect())?
        }
        How::Info => unreachable!(),
        How::Duration(d) => TimeMap::linear(d * rate / src.len() as f64),
        How::Markers(pts) => TimeMap::new(pts.iter().map(|p| (p.0 * rate, p.1 * rate)).collect())
            .map_err(|_| "the times in the warp file must move forward in both columns".to_string())?,
    };
    if let Some(r) = map.slopes().find(|r| !(0.05..=20.0).contains(r)) {
        return Err(format!("stretching by {r:.3}x is outside the supported range (0.05x to 20x)"));
    }
    let len = map.forward(src.len() as f64).round().max(0.0) as usize;

    let voice = args.voice.unwrap_or_else(|| taut::cycle::voicing(&src.channels, src.rate) > SOLO_VOICE);
    let mut cfg = if voice { Config::for_voice(src.rate) } else { Config::for_rate(src.rate) };
    cfg.threads = threads;
    let onsets = taut::onset::detect(&src.channels, src.rate, 1.0, threads);
    let channels = stretch(&src.channels, src.rate, &map, &onsets, len, &cfg);
    if channels.iter().flatten().any(|v| !v.is_finite()) {
        return Err("the result was not valid audio, so nothing was written".into());
    }

    let mut out = Audio { rate: src.rate, channels, speakers: src.speakers };
    let peak = taut::peak::true_peak(&out.channels);
    let over = 20.0 * peak.log10();
    let fitted = peak > 1.0 && !args.keep_level;
    if fitted {
        out.channels.iter_mut().flatten().for_each(|v| *v /= peak);
        if !args.quiet {
            say!("turned down {over:.1} dB so it does not distort (--keep-level prevents this)");
        }
    } else if peak > 1.0 {
        let fate = if args.depth == Depth::Float32 { "turn it down before playing it" } else { "it is distorted" };
        warn!("warning: peaks reach +{over:.1} dB; {fate}");
    }
    wav::write(&output, &out, args.depth).map_err(|e| format!("{}: {e}", output.display()))?;
    if args.json {
        say!(
            "{{\"output\":{},\"input_seconds\":{:.3},\"output_seconds\":{:.3},\"ratio\":{:.6},\"channels\":{},\"sample_rate\":{},\"mode\":\"{}\",\"transients\":{},\"true_peak_db\":{:.2},\"gain_db\":{:.2}}}",
            quote(&output.to_string_lossy()),
            src.len() as f64 / rate,
            len as f64 / rate,
            len as f64 / src.len() as f64,
            out.channels.len(),
            src.rate,
            if voice { "voice" } else { "music" },
            onsets.len(),
            (if fitted { 0.0 } else { over }).max(-200.0),
            if fitted { -over } else { 0.0 },
        );
    }
    if !args.quiet {
        let secs = |n: usize| n as f64 / rate;
        let voice = if voice { " (solo voice)" } else { "" };
        say!("{}: {:.2} s -> {:.2} s{voice}, took {:.1} s", output.display(), secs(src.len()), secs(len), began.elapsed().as_secs_f64());
    }
    Ok(())
}

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    let asks = |short: &str, long: &str| argv.iter().take_while(|a| *a != "--").any(|a| a == short || a == long);
    if argv.is_empty() || asks("-h", "--help") {
        say!("{}", HELP.trim_end());
        return ExitCode::SUCCESS;
    }
    if asks("--skill", "--skill") {
        say!("{}", include_str!("../skills/taut/SKILL.md").trim_end());
        return ExitCode::SUCCESS;
    }
    if asks("-V", "--version") {
        say!("taut {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let args = match parse(argv.into_iter()) {
        Ok(args) => args,
        Err(e) => {
            warn!("taut: {e}");
            return ExitCode::from(2);
        }
    };
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            warn!("taut: {e}");
            ExitCode::FAILURE
        }
    }
}

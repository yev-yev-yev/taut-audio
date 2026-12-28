use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use taut::wav::{self, Audio, Depth};

fn folder(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn taut(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_taut")).args(args).current_dir(dir).output().unwrap()
}

fn code(dir: &Path, args: &[&str]) -> i32 {
    taut(dir, args).status.code().expect("crashed")
}

fn beats(channels: usize) -> Audio {
    let mut seed = 1u32;
    let x: Vec<f32> = (0..88200)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let decay = (-((i % 11025) as f32) / 800.0).exp();
            0.4 * decay * (seed as f32 / u32::MAX as f32 - 0.5) + 0.2 * (i as f32 * 0.03).sin()
        })
        .collect();
    Audio { rate: 44100, channels: vec![x; channels], speakers: None }
}

fn save(dir: &Path, name: &str, audio: &Audio) {
    wav::write(&dir.join(name), audio, Depth::Float32).unwrap();
}

#[test]
fn stretches_to_the_asked_length() {
    let dir = folder("length");
    save(&dir, "a.wav", &beats(2));
    let out = taut(&dir, &["a.wav", "0.8", "b.wav", "--json"]);
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout).unwrap().contains("\"output_seconds\":2.500"));
    let b = wav::parse(&std::fs::read(dir.join("b.wav")).unwrap()).unwrap();
    assert_eq!((b.len(), b.channels.len()), (110250, 2));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "left a temporary file behind");
}

#[test]
fn understands_every_kind_of_amount() {
    let dir = folder("amounts");
    save(&dir, "a.wav", &beats(1));
    std::fs::write(dir.join("warp.txt"), "1 1.5 # later\n0:02, 0:03\n").unwrap();
    for (args, name, samples) in [
        (&["a.wav", "2"][..], "a-2.wav", 44100),
        (&["a.wav", "0.5x"], "a-0.5x.wav", 176400),
        (&["a.wav", "0:03"], "a-0m03.wav", 132300),
        (&["a.wav", "2.5s"], "a-2.5s.wav", 110250),
        (&["a.wav", "150bpm", "--from", "120"], "a-150bpm.wav", 70560),
        (&["a.wav", "--warp", "warp.txt"], "a-warped.wav", 132300),
    ] {
        assert_eq!(code(&dir, args), 0, "{args:?}");
        let out = wav::parse(&std::fs::read(dir.join(name)).unwrap()).unwrap();
        assert_eq!(out.len(), samples, "{args:?}");
    }
    assert_eq!(code(&dir, &["a.wav", "2"]), 0);
    assert!(dir.join("a-2-2.wav").exists());
}

#[test]
fn any_number_of_threads_gives_the_same_file() {
    let dir = folder("threads");
    save(&dir, "a.wav", &beats(2));
    let bytes = |n: &str| {
        assert_eq!(code(&dir, &["a.wav", "1.1", "b.wav", "--force", "--threads", n]), 0);
        std::fs::read(dir.join("b.wav")).unwrap()
    };
    let one = bytes("1");
    assert!(["2", "3", "8"].iter().all(|n| bytes(n) == one));
}

#[test]
fn turns_down_only_what_would_distort() {
    let dir = folder("level");
    let mut loud = beats(1);
    loud.channels[0].iter_mut().for_each(|v| *v *= 4.0);
    save(&dir, "loud.wav", &loud);
    save(&dir, "quiet.wav", &beats(1));
    let peak = |args: &[&str]| {
        assert_eq!(code(&dir, &[args, &["b.wav", "--force", "--quiet"]].concat()), 0);
        let out = wav::parse(&std::fs::read(dir.join("b.wav")).unwrap()).unwrap();
        taut::peak::true_peak(&out.channels)
    };
    assert!((0.99..1.001).contains(&peak(&["loud.wav", "1.1"])));
    assert!(peak(&["loud.wav", "1.1", "--keep-level"]) > 1.05);
    assert_eq!(peak(&["quiet.wav", "1.1"]), peak(&["quiet.wav", "1.1", "--keep-level"]));
}

#[test]
fn never_damages_the_input() {
    let dir = folder("input");
    save(&dir, "a.wav", &beats(1));
    let before = std::fs::read(dir.join("a.wav")).unwrap();
    std::fs::hard_link(dir.join("a.wav"), dir.join("link.wav")).unwrap();
    assert_eq!(code(&dir, &["a.wav", "1.1", "a.wav", "--force"]), 1);
    assert_eq!(code(&dir, &["a.wav", "1.1", "link.wav"]), 1);
    assert_eq!(code(&dir, &["a.wav", "1.1", "link.wav", "--force"]), 0);
    assert_eq!(std::fs::read(dir.join("a.wav")).unwrap(), before);
}

#[test]
fn rejects_command_lines_that_make_no_sense() {
    let dir = folder("usage");
    save(&dir, "a.wav", &beats(1));
    for args in [
        &["a.wav"][..],
        &["a.wav", "0"],
        &["a.wav", "128"],
        &["a.wav", "b.wav"],
        &["a.wav", "0:00"],
        &["a.wav", "1.1", "b.mp3"],
        &["a.wav", "1.1", "b.wav", "c.wav"],
        &["a.wav", "1.1", "--voice", "--music"],
        &["a.wav", "1.1", "--from", "120"],
        &["a.wav", "1.1", "--straighten"],
        &["a.wav", "1.1", "--bits"],
        &["a.wav", "1.1", "--quiet=yes"],
        &["a.wav", "1.1", "--wat"],
        &["a.wav", "--info", "--force"],
    ] {
        assert_eq!(code(&dir, args), 2, "{args:?}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn reports_failures_without_writing() {
    let dir = folder("failures");
    let mut loud = beats(1);
    save(&dir, "a.wav", &loud);
    loud.channels[0][500] = 1e25;
    save(&dir, "loud.wav", &loud);
    std::fs::write(dir.join("short.wav"), b"RIFF\x04\0\0\0WAVE").unwrap();
    for (input, output) in [("loud.wav", "b.wav"), ("short.wav", "b.wav"), ("none.wav", "b.wav"), ("a.wav", "no/b.wav")] {
        assert_eq!(code(&dir, &[input, "1.1", output]), 1, "{input} to {output}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
}

#[test]
fn no_beat_is_null_in_json() {
    let dir = folder("beatless");
    save(&dir, "a.wav", &Audio { rate: 44100, channels: vec![vec![0.0; 44100]], speakers: None });
    let out = taut(&dir, &["a.wav", "--info", "--json"]);
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout).unwrap().contains("\"bpm\":null,\"tempo_steady\":false"));
    assert_eq!(code(&dir, &["a.wav", "120bpm"]), 1);
}

#[test]
fn dashes_and_double_dash_are_file_names() {
    let dir = folder("dashes");
    save(&dir, "-r=1.wav", &beats(1));
    assert_eq!(code(&dir, &["--", "-r=1.wav", "1.1", "b.wav"]), 0);
}

#[test]
fn the_skill_covers_every_flag() {
    let dir = folder("skill");
    let print = |flag| String::from_utf8(taut(&dir, &[flag]).stdout).unwrap();
    let (help, skill) = (print("--help"), print("--skill"));
    assert!(skill.starts_with("---\nname: taut") || skill.starts_with("---\r\nname: taut"));
    for flag in help.split_whitespace().filter(|w| w.starts_with("--")).map(|w| w.trim_matches(',')) {
        assert!(skill.contains(flag), "{flag}");
    }
}

#[test]
fn survives_a_closed_pipe() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_taut")).arg("--help").stdout(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    assert!(child.wait().unwrap().success());
}

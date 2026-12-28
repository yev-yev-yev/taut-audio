use taut::{
    cycle::follow,
    stretch::{Config, stretch},
    timemap::TimeMap,
};

#[test]
fn voice_mode_keeps_pulses_sharp() {
    let rate = 44100;
    let mut phase = 0f64;
    let x: Vec<f32> = (0..4 * rate)
        .map(|i| {
            phase += 120.0 * (1.0 + 0.1 * (i as f64 / rate as f64 * 8.0).sin()) / rate as f64;
            (1..=50).map(|k| (std::f64::consts::TAU * phase * k as f64).cos()).sum::<f64>() as f32 * 0.02
        })
        .collect();
    let measure = |y: &[f32]| {
        let peaks: f32 = y.chunks(1024).map(|c| c.iter().fold(0f32, |a, v| a.max(v.abs()))).sum::<f32>() / (y.len() / 1024) as f32;
        peaks / (y.iter().map(|v| v * v).sum::<f32>() / y.len() as f32).sqrt()
    };
    let sharpness = |voice: bool| {
        let cfg = if voice { Config::for_voice(rate) } else { Config::for_rate(rate) };
        let y = &stretch(std::slice::from_ref(&x), rate, &TimeMap::linear(1.25), &[], x.len() * 5 / 4, &cfg)[0];
        measure(&y[rate as usize..4 * rate as usize])
    };
    let (plain, voice) = (sharpness(false), sharpness(true));
    let source = measure(&x);
    println!("peak over level: {source:.2} source, {plain:.2} plain, {voice:.2} voice");
    assert!(voice > 0.85 * source && voice > plain);
}

#[test]
fn a_breathy_voice_is_followed_without_letting_go() {
    let (rate, hop) = (44100, 256);
    let (mut phase, mut seed) = (0f64, 1u32);
    let x: Vec<f32> = (0..2 * rate)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            phase += 140.0 * (1.0 + 0.05 * (i as f64 / rate as f64 * 6.0).sin()) / rate as f64;
            let pulses: f64 = (1..=40).map(|k| (std::f64::consts::TAU * phase * k as f64).cos()).sum();
            0.02 * pulses as f32 + 0.15 * (seed as f32 / u32::MAX as f32 - 0.5)
        })
        .collect();
    let frames = (x.len() as f64 / 1.03) as usize / hop;
    let onset = [rate as f64];
    let nominal: Vec<i64> = (0..frames).map(|i| ((i * hop) as f64 * 1.03).round() as i64).collect();
    let sources = follow(&[x], rate, hop, &onset, &nominal);
    let voiced = &sources[20..frames - 20];
    let first = voiced.iter().position(|s| s.1).unwrap();
    assert!(first < 20 && voiced[first..].iter().all(|s| s.1));
    let furthest = sources.iter().zip(&nominal).map(|(s, n)| (s.0 - n).abs()).max().unwrap();
    assert!(furthest < rate as i64 * 18 / 1000);
}

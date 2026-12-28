use std::f64::consts::TAU;
use taut::{
    onset,
    stretch::{Config, stretch},
    timemap::TimeMap,
};

const RATE: u32 = 44100;

fn run(x: Vec<Vec<f32>>, ratio: f64) -> Vec<Vec<f32>> {
    let onsets = onset::detect(&x, RATE, 1.0, 4);
    let len = (x[0].len() as f64 * ratio) as usize;
    stretch(&x, RATE, &TimeMap::linear(ratio), &onsets, len, &Config::for_rate(44100))
}

fn tone(f: f64, len: usize) -> Vec<f32> {
    (0..len).map(|i| (0.2 * (TAU * f * i as f64 / RATE as f64).sin()) as f32).collect()
}

/// Energy left after removing the best-fitting sinusoid at each frequency, in dB.
fn residual_db(x: &[f32], freqs: &[f64]) -> f64 {
    let n = x.len();
    let win = |i: usize| 0.5 - 0.5 * (TAU * i as f64 / n as f64).cos();
    let mut r: Vec<f64> = x.iter().map(|&v| v as f64).collect();
    let total: f64 = r.iter().map(|v| v * v).sum();
    for _ in 0..4 {
        for f in freqs {
            let (mut s, mut c, mut w) = (0.0, 0.0, 0.0);
            for (i, v) in r.iter().enumerate() {
                let (sn, cs) = (TAU * f * i as f64 / RATE as f64).sin_cos();
                s += v * sn * win(i);
                c += v * cs * win(i);
                w += win(i) / 2.0;
            }
            for (i, v) in r.iter_mut().enumerate() {
                let (sn, cs) = (TAU * f * i as f64 / RATE as f64).sin_cos();
                *v -= (s * sn + c * cs) / w;
            }
        }
    }
    10.0 * (r.iter().map(|v| v * v).sum::<f64>() / total).log10()
}

#[test]
fn unity_ratio_is_transparent() {
    let mut seed = 1u32;
    let x: Vec<f32> = (0..60000)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as i32 as f32) / 4.3e9
        })
        .collect();
    let y = run(vec![x.clone()], 1.0);
    let err = x.iter().zip(&y[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(err < 5e-4, "{err}");
}

#[test]
fn steady_tones_stay_pure_and_in_tune() {
    let freqs = [55.0, 220.0, 277.18, 329.63, 880.0, 1501.0, 3520.0, 9000.0];
    let mut x = vec![0f32; 4 * RATE as usize];
    for f in freqs {
        x.iter_mut().zip(tone(f, 4 * RATE as usize)).for_each(|(x, t)| *x += t);
    }
    for ratio in [0.5, 0.8, 0.97, 1.03, 1.25, 1.5, 2.0] {
        let y = run(vec![x.clone()], ratio);
        let q = y[0].len() / 4;
        let db = residual_db(&y[0][q..2 * q], &freqs);
        println!("tones x{ratio}: residual {db:.1} dB");
        assert!(db < -40.0, "ratio {ratio}: {db}");
    }
}

#[test]
fn clicks_stay_sharp_and_on_time() {
    let mut x = tone(200.0, 3 * RATE as usize);
    let clicks = [30000usize, 52050, 74100, 96150];
    for c in clicks {
        x[c] += 0.9;
    }
    for ratio in [0.6, 0.8, 1.25, 1.7] {
        let y = &run(vec![x.clone()], ratio)[0];
        for c in clicks {
            let at = (c as f64 * ratio) as usize;
            let d2 = |i: usize| (y[i + 1] - 2.0 * y[i] + y[i - 1]).powi(2) as f64;
            let near: f64 = (at - 44..at + 44).map(d2).sum();
            let wide: f64 = (at - 3000..at + 3000).map(d2).sum();
            println!("click x{ratio}: {:.3} of energy within 1 ms", near / wide);
            assert!(near / wide > 0.85, "ratio {ratio} click {c}");
        }
    }
}

#[test]
fn channels_keep_their_relationship() {
    let mono = tone(440.0, 2 * RATE as usize);
    let gains = [1.0, -0.5, 0.25, 0.0, 0.7, 0.7];
    let x: Vec<Vec<f32>> = gains.iter().map(|g| mono.iter().map(|v| v * g).collect()).collect();
    let y = run(x, 1.3);
    for (c, g) in gains.iter().enumerate() {
        let err = y[0].iter().zip(&y[c]).map(|(a, b)| (a * g - b).abs()).fold(0.0, f32::max);
        assert!(err < 1e-4, "channel {c}: {err}");
    }
}

#[test]
fn pads_hold_steady_under_drums() {
    let len = 4 * RATE as usize;
    let mut x = tone(440.0, len);
    for f in [1000.0, 3000.0, 6000.0] {
        x.iter_mut().zip(tone(f, len)).for_each(|(x, t)| *x += t * 0.5);
    }
    let mut seed = 7u32;
    for hit in (11025..len - 9000).step_by(16537) {
        for i in 0..8000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            x[hit + i] += seed as i32 as f32 / 4.3e9 * (-(i as f32) / 1500.0).exp();
        }
    }
    let level = |y: &[f32], f: f64| -> Vec<f64> {
        let block = 2205;
        let demod = |b: usize| {
            let (mut s, mut c) = (0.0, 0.0);
            for i in b * block..(b + 2) * block {
                let w = 0.5 - 0.5 * (TAU * (i - b * block) as f64 / (2 * block) as f64).cos();
                let (sn, cs) = (TAU * f * i as f64 / RATE as f64).sin_cos();
                s += y[i] as f64 * sn * w;
                c += y[i] as f64 * cs * w;
            }
            2.0 * s.hypot(c) / block as f64
        };
        (4..y.len() / block - 6).map(demod).collect()
    };
    for ratio in [0.75, 1.0, 1.25] {
        let y = &run(vec![x.clone()], ratio)[0];
        for (f, amp) in [(440.0, 0.2), (1000.0, 0.1), (3000.0, 0.1), (6000.0, 0.1)] {
            let dip = level(y, f).into_iter().fold(f64::MAX, f64::min) / amp;
            println!("pad {f} Hz x{ratio}: lowest level {:.2} dB", 20.0 * dip.log10());
            assert!(dip > 0.7, "ratio {ratio} at {f} Hz: {dip}");
        }
    }
}

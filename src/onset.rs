use crate::fft::RealFft;

const BANDS: usize = 40;
/// Bands below about 200 Hz.
const BASS_BANDS: usize = 8;
const BASS_WEIGHT: f32 = 3.0;
const NOVELTY_HOPS: usize = 4;

/// How much new energy arrives in each frame, favouring the bass, and the number of frames per second.
pub(crate) fn novelty(channels: &[Vec<f32>], rate: u32, threads: usize) -> (Vec<f32>, f64) {
    let n = 64 * crate::stretch::rate_scale(rate);
    let hop = n / NOVELTY_HOPS;
    let len = channels.first().map_or(0, Vec::len);
    (flux(channels, len, rate, n, hop, BASS_WEIGHT, threads), rate as f64 / hop as f64)
}

/// Sample positions of percussive attacks in `channels`.
pub fn detect(channels: &[Vec<f32>], rate: u32, sensitivity: f32, threads: usize) -> Vec<f64> {
    let len = channels.first().map_or(0, Vec::len);
    let n = 64 * crate::stretch::rate_scale(rate);
    let hop = n / 8;
    if len < 2 * n {
        return Vec::new();
    }
    let flux = flux(channels, len, rate, n, hop, 1.0, threads);
    let secs = |s: f32| (s * rate as f32 / hop as f32).ceil() as usize;
    let (near, before, after) = (secs(0.03), secs(0.15), secs(0.1));
    let mut found: Vec<f64> = Vec::new();
    for i in 1..flux.len() {
        let v = flux[i];
        let around = &flux[i.saturating_sub(near)..(i + near).min(flux.len())];
        if around.iter().any(|&f| f > v) {
            continue;
        }
        let ctx = &flux[i.saturating_sub(before)..(i + after).min(flux.len())];
        let mean = ctx.iter().sum::<f32>() / ctx.len() as f32;
        if v < (1.5 * mean + 0.35) / sensitivity {
            continue;
        }
        let t = refine(channels, len, i * hop, n);
        if found.last().is_none_or(|&p| t as f64 > p + 0.03 * rate as f64) {
            found.push(t as f64);
        }
    }
    found
}

fn flux(channels: &[Vec<f32>], len: usize, rate: u32, n: usize, hop: usize, bass: f32, threads: usize) -> Vec<f32> {
    let frames = len / hop;
    let fft = RealFft::new(n);
    let win: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * (i as f32 + 0.5) / n as f32).cos()).collect();
    let edge = |b: usize| {
        let f = 60.0 * (16000.0f32 / 60.0).powf(b as f32 / BANDS as f32);
        ((f * n as f32 / rate as f32) as usize + b / 4).min(n / 2)
    };
    let edges: Vec<usize> = (0..=BANDS).map(edge).collect();
    let mut bands = vec![0f32; frames * BANDS];
    let per = frames.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (t, out) in bands.chunks_mut(per * BANDS).enumerate() {
            let (fft, win, edges) = (&fft, &win, &edges);
            s.spawn(move || {
                let mut x = vec![0f32; n];
                let (mut re, mut im) = (vec![0f32; n / 2 + 1], vec![0f32; n / 2 + 1]);
                for (j, row) in out.chunks_exact_mut(BANDS).enumerate() {
                    let start = ((t * per + j) * hop) as isize - (n / 2) as isize;
                    for (i, x) in x.iter_mut().enumerate() {
                        let p = start + i as isize;
                        *x = if p >= 0 && (p as usize) < len { channels.iter().map(|c| c[p as usize]).sum::<f32>() * win[i] } else { 0.0 };
                    }
                    fft.forward(&x, &mut re, &mut im);
                    for (b, v) in row.iter_mut().enumerate() {
                        let (lo, hi) = (edges[b], edges[b + 1].max(edges[b] + 1));
                        let e: f32 = (lo..hi).map(|k| re[k] * re[k] + im[k] * im[k]).sum();
                        *v = (1.0 + 30.0 * (e / (hi - lo) as f32).sqrt() / (n / 64) as f32).ln();
                    }
                }
            });
        }
    });
    let lag = n / 2 / hop;
    (0..frames)
        .map(|i| {
            if i < lag {
                return 0.0;
            }
            let (now, old) = (&bands[i * BANDS..][..BANDS], &bands[(i - lag) * BANDS..][..BANDS]);
            let rise = |r: std::ops::Range<usize>| now[r.clone()].iter().zip(&old[r]).map(|(a, b)| (a - b).max(0.0)).sum::<f32>();
            (bass * rise(0..BASS_BANDS) + rise(BASS_BANDS..BANDS)) / BANDS as f32
        })
        .collect()
}

/// Position of the attack nearest frame `at` of `novelty`, in samples.
pub(crate) fn attack(channels: &[Vec<f32>], rate: u32, at: f64) -> f64 {
    let n = 64 * crate::stretch::rate_scale(rate);
    refine(channels, channels[0].len(), (at * (n / NOVELTY_HOPS) as f64).max(0.0) as usize, n) as f64
}

/// Finds the steepest energy rise near `coarse`.
fn refine(channels: &[Vec<f32>], len: usize, coarse: usize, n: usize) -> usize {
    let step = n / 32;
    let rough = steepest(channels, len, coarse.saturating_sub(n * 5 / 8), coarse + n / 2, step).unwrap_or(coarse);
    steepest(channels, len, rough.saturating_sub(10 * step), rough + 10 * step, step / 8).unwrap_or(rough)
}

fn steepest(channels: &[Vec<f32>], len: usize, lo: usize, hi: usize, step: usize) -> Option<usize> {
    const SIDE: usize = 8;
    let (lo, hi, step) = (lo.max(1), hi.min(len), step.max(1));
    let env: Vec<f32> = (lo..hi)
        .step_by(step)
        .map(|s| {
            let r = s..(s + step).min(hi);
            channels.iter().map(|c| r.clone().map(|i| (c[i] - c[i - 1]).powi(2)).sum::<f32>()).sum()
        })
        .collect();
    let floor = env.iter().sum::<f32>() / env.len().max(1) as f32 * 0.02 + 1e-12;
    let score = |i: usize| {
        let a: f32 = env[i..(i + SIDE).min(env.len())].iter().sum();
        let b: f32 = env[i.saturating_sub(SIDE)..i].iter().sum();
        (a / (b + floor)).max(1e-9).ln() * a.sqrt()
    };
    let best = (SIDE..env.len().saturating_sub(SIDE)).max_by(|&a, &b| score(a).total_cmp(&score(b)));
    best.map(|i| lo + i * step)
}

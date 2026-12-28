//! eval <src.wav> <stretched.wav> <ratio>: how far each short-time spectrum of the output
//! is from the source spectrum at the matching time, in dB (lower is better).
use taut::{fft::RealFft, wav};

fn spectrum(fft: &RealFft, win: &[f32], x: &[f32], at: i64, bands: &[usize]) -> Vec<f32> {
    let n = win.len();
    let mut b = vec![0f32; n];
    for i in 0..n {
        let p = at - (n / 2) as i64 + i as i64;
        if p >= 0 && (p as usize) < x.len() {
            b[i] = x[p as usize] * win[i];
        }
    }
    let (mut re, mut im) = (vec![0f32; n / 2 + 1], vec![0f32; n / 2 + 1]);
    fft.forward(&b, &mut re, &mut im);
    bands.windows(2).map(|w| (w[0]..w[1]).map(|k| re[k] * re[k] + im[k] * im[k]).sum::<f32>() / (w[1] - w[0]) as f32).collect()
}

/// Mean dB error of the 1 ms high-frequency envelope from 15 ms before to 5 ms after each onset, or NaN without onsets.
fn attack(s: &[f32], o: &[f32], ratio: f64, rate: u32) -> f64 {
    let ms = rate as usize / 1000;
    let env = |x: &[f32], at: i64| -> Vec<f32> {
        (0..20i64)
            .map(|b| {
                let p = at + (b - 15) * ms as i64;
                (p..p + ms as i64).map(|i| if i >= 1 && (i as usize) < x.len() { (x[i as usize] - x[i as usize - 1]).powi(2) } else { 0.0 }).sum()
            })
            .collect()
    };
    let onsets = taut::onset::detect(&[s.to_vec()], rate, 1.0, 4);
    let mut sum = 0f64;
    for &t in &onsets {
        let a = env(s, t as i64);
        let floor = a.iter().fold(0f32, |m, &v| m.max(v)) * 1e-4 + 1e-12;
        let c = (t * ratio) as i64;
        let err = |j: i64| {
            let b = env(o, c + j * 8);
            a.iter().zip(&b).map(|(a, b)| (10.0 * ((a + floor) / (b + floor)).log10()).abs()).sum::<f32>() / 20.0
        };
        let reach = 15 * ms as i64 / 8;
        sum += (-reach..=reach).map(err).fold(f32::MAX, f32::min) as f64;
    }
    sum / onsets.len() as f64
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (src, out) = (wav::parse(&std::fs::read(&a[1]).unwrap()).unwrap(), wav::parse(&std::fs::read(&a[2]).unwrap()).unwrap());
    let ratio: f64 = a[3].parse().unwrap();
    let rate = src.rate as f32;
    let mid = |a: &wav::Audio| (0..a.len()).map(|i| a.channels.iter().map(|c| c[i]).sum::<f32>()).collect::<Vec<_>>();
    let (s, o) = (mid(&src), mid(&out));
    let mut line = String::new();
    for (n, nb) in [(128usize, 12usize), (512, 24), (2048, 60), (8192, 0)] {
        let fft = RealFft::new(n);
        let win: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect();
        let top = (16000.0 / rate * n as f32) as usize;
        let mut bands: Vec<usize> = if nb == 0 {
            (4..(5000.0 / rate * n as f32) as usize).collect()
        } else {
            (0..=nb).map(|b| (top as f32 * (30f32.powf(b as f32 / nb as f32) - 1.0) / 29.0) as usize).collect()
        };
        bands.dedup();
        let hop = (n / 2).clamp(256, 2048);
        let step = (0.002 * rate) as i64;
        let floor_abs = (n as f32).powi(2) * 1e-9;
        let (mut sum, mut wsum) = (0f64, 0f64);
        let mut t = n as i64;
        while (t as usize) < o.len().saturating_sub(n) {
            let y = spectrum(&fft, &win, &o, t, &bands);
            let c = (t as f64 / ratio).round() as i64;
            let mut best = (f32::MAX, 0f32);
            for j in -6..=6 {
                let x = spectrum(&fft, &win, &s, c + j * step, &bands);
                let peak = x.iter().fold(0f32, |a, &b| a.max(b));
                let floor = peak * 1e-5 + floor_abs;
                let d = x.iter().zip(&y).map(|(a, b)| (10.0 * ((a + floor) / (b + floor)).log10()).abs()).sum::<f32>() / x.len() as f32;
                if d < best.0 {
                    best = (d, peak);
                }
            }
            let w = (best.1 as f64 + 1e-9).powf(0.25);
            sum += best.0 as f64 * w;
            wsum += w;
            t += hop as i64;
        }
        line += &format!("{:7.3}", sum / wsum);
    }
    println!("{line}{:7.3}", attack(&s, &o, ratio, src.rate));
}

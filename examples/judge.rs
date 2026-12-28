//! Independent checks for phase-vocoder faults, on synthetic signals with a known ideal and on real audio.
//!   judge gen KIND RATIO OUT.wav      ideal signal at RATIO (1 = the source to stretch)
//!   judge synth KIND RATIO OUT.wav    score a stretched synthetic signal
//!   judge real SRC.wav OUT.wav RATIO  score stretched real audio against its source
use std::f64::consts::TAU;
use taut::{fft::RealFft, wav};

const RATE: f64 = 44100.0;
const SECS: f64 = 10.0;
const HIT_EVERY: f64 = 0.45;

struct Noise(u64);
impl Noise {
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn gauss(&mut self) -> f64 {
        (-2.0 * (1.0 - self.unit()).ln()).sqrt() * (TAU * self.unit()).cos()
    }
}

/// Fundamental's phase in cycles at source time t.
fn cycles(kind: &str, t: f64) -> f64 {
    match kind {
        "vib" | "vibdrums" => {
            let (depth, w) = (0.02, TAU * 5.0);
            220.0 * (t + depth / w * (1.0 - (w * t).cos()))
        }
        "steady" | "steadydrums" => 220.0 * t,
        "pulse" => 110.0 * t + 1.5 * t * t,
        "talk" => {
            let (depth, w) = (0.12, TAU * 1.3);
            120.0 * (t + depth / w * (1.0 - (w * t).cos()))
        }
        _ => 0.0,
    }
}

fn partials(kind: &str) -> usize {
    match kind {
        "pulse" | "talk" => 50,
        "noise" | "tail" | "burst" => 0,
        _ => 20,
    }
}

fn amp(kind: &str, k: usize) -> f64 {
    if matches!(kind, "pulse" | "talk") { 0.02 } else { 0.1 / k as f64 }
}

fn tail_env(t: f64) -> f64 {
    10f64.powf(-2.0 * (t % 5.0 / 2.5 - 1.0).abs())
}

fn make(kind: &str, r: f64) -> Vec<Vec<f32>> {
    let len = (SECS * RATE * r) as usize;
    let mut y = vec![vec![0f64; len]; 2];
    let mut g = Noise(if r == 1.0 { 1 } else { 99 });
    for i in 0..len {
        let t = i as f64 / RATE / r;
        let c = r * cycles(kind, t);
        let mut v = 0.0;
        for k in 1..=partials(kind) {
            v += amp(kind, k) * (TAU * c * k as f64).cos();
        }
        y[0][i] += v;
        y[1][i] += v;
        if kind == "noise" || kind == "tail" {
            let e = if kind == "tail" { tail_env(t) } else { 1.0 } * 0.1;
            let (m, a, b) = (g.gauss(), g.gauss(), g.gauss());
            y[0][i] += e * 0.5f64.sqrt() * (m + a);
            y[1][i] += e * 0.5f64.sqrt() * (m + b);
        }
    }
    if kind.ends_with("drums") || kind == "burst" {
        let mut hits = Noise(5);
        let mut at = HIT_EVERY;
        while at < SECS - 0.3 {
            let p = (at * r * RATE) as usize;
            for i in 0..6000usize {
                let v = 0.3 * hits.gauss() * (-(i as f64) / 700.0).exp();
                if p + i < len {
                    y[0][p + i] += v;
                    y[1][p + i] += v;
                }
            }
            at += HIT_EVERY;
        }
    }
    y.into_iter().map(|c| c.into_iter().map(|v| v as f32).collect()).collect()
}

fn db(x: f64) -> f64 {
    10.0 * x.max(1e-30).log10()
}

fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len().max(1) as f64
}

fn std(x: &[f64]) -> f64 {
    let m = mean(x);
    mean(&x.iter().map(|v| (v - m).powi(2)).collect::<Vec<_>>()).sqrt()
}

/// residual dB, level wobble dB, pitch error cents, harmonic phase incoherence (0..1)
fn tones(kind: &str, r: f64, y: &[f32]) -> Vec<(&'static str, f64)> {
    let (w, hop) = (1323usize, 441usize);
    let win: Vec<f64> = (0..w).map(|i| (0.5 - 0.5 * (TAU * i as f64 / w as f64).cos()) / (w as f64 / 2.0)).collect();
    let (from, to) = ((RATE * r) as usize, (RATE * r * (SECS - 1.0)) as usize);
    let frames = (to - from) / hop;
    let phase: Vec<f64> = (0..y.len() + w).map(|i| r * cycles(kind, i as f64 / RATE / r)).collect();
    let np = partials(kind);
    let mut z = vec![vec![(0f64, 0f64); frames]; np];
    for k in 1..=np {
        for f in 0..frames {
            let s = from + f * hop - w / 2;
            for i in 0..w {
                let (sn, cs) = (TAU * phase[s + i] * k as f64).sin_cos();
                let v = y.get(s + i).copied().unwrap_or(0.0) as f64 * win[i] * 2.0;
                z[k - 1][f].0 += v * cs;
                z[k - 1][f].1 -= v * sn;
            }
        }
    }
    let mut res: Vec<f64> = y[from..from + (frames - 1) * hop].iter().map(|&v| v as f64).collect();
    let total: f64 = res.iter().map(|v| v * v).sum();
    for k in 1..=np {
        for (i, v) in res.iter_mut().enumerate() {
            let (f, u) = (i / hop, (i % hop) as f64 / hop as f64);
            let (a, b) = (z[k - 1][f], z[k - 1][f + 1]);
            let (sn, cs) = (TAU * phase[from + i] * k as f64).sin_cos();
            *v -= (a.0 + u * (b.0 - a.0)) * cs - (a.1 + u * (b.1 - a.1)) * sn;
        }
    }
    let arg = |c: (f64, f64)| c.1.atan2(c.0);
    let wrap = |x: f64| x - TAU * (x / TAU).round();
    let mut wob = Vec::new();
    let mut inc = Vec::new();
    for k in 1..=np.min(12) {
        wob.push(std(&z[k - 1].iter().map(|c| db(c.0 * c.0 + c.1 * c.1)).collect::<Vec<_>>()));
        if k > 1 {
            let (mut c, mut s) = (0.0, 0.0);
            for f in 0..frames {
                let d = arg(z[k - 1][f]) - k as f64 * arg(z[0][f]);
                c += d.cos();
                s += d.sin();
            }
            inc.push(1.0 - c.hypot(s) / frames as f64);
        }
    }
    let k = 2;
    let f0 = 220.0 * k as f64;
    let cents: Vec<f64> = z[k - 1].windows(2).map(|p| (wrap(arg(p[1]) - arg(p[0])) * RATE / hop as f64 / TAU / f0 * 1731.0).powi(2)).collect();
    vec![
        ("resid_dB", db(res.iter().map(|v| v * v).sum::<f64>() / total)),
        ("wobble_dB", mean(&wob)),
        ("cents_rms", mean(&cents).sqrt()),
        ("incoher", mean(&inc)),
    ]
}

/// Kurtosis-like peakiness of each 9 ms slice after a 1 kHz differencing high-pass, averaged in dB.
fn crest(x: &[f32], at: i64, n: usize) -> Option<f64> {
    let a = at - n as i64 / 2;
    if a < 1 || a as usize + n > x.len() {
        return None;
    }
    let a = a as usize;
    let (mut p2, mut p4) = (0f64, 0f64);
    for i in a..a + n {
        let v = (x[i] - x[i - 1]) as f64;
        p2 += v * v;
        p4 += v.powi(4);
    }
    (p2 > 1e-9).then(|| db(p4 * n as f64 / (p2 * p2)))
}

fn power(fft: &RealFft, n: usize, x: &[f32], at: i64) -> Vec<f64> {
    let b: Vec<f32> = (0..n)
        .map(|i| {
            let p = at - (n / 2) as i64 + i as i64;
            let w = 0.5 - 0.5 * (TAU * i as f64 / n as f64).cos();
            usize::try_from(p).ok().and_then(|p| x.get(p)).copied().unwrap_or(0.0) * w as f32
        })
        .collect();
    let (mut re, mut im) = (vec![0f32; n / 2 + 1], vec![0f32; n / 2 + 1]);
    fft.forward(&b, &mut re, &mut im);
    re.iter().zip(&im).map(|(a, b)| (a * a + b * b) as f64).collect()
}

/// Geometric over arithmetic mean in dB: -2.5 for Gaussian noise, lower when tonal.
fn flatness(p: &[f64]) -> f64 {
    let m = mean(p) + 1e-20;
    mean(&p.iter().map(|v| db(v + m * 1e-9)).collect::<Vec<_>>()) - db(m)
}

struct NoiseStats {
    flat: f64,
    persist: f64,
    kurt: f64,
    modulation: [f64; 4],
    bands: Vec<f64>,
    repeat: f64,
}

fn noise_stats(x: &[f32], env: impl Fn(usize) -> f64) -> NoiseStats {
    let n = 1usize << 18;
    let from = (x.len() - n) / 2;
    let v: Vec<f32> = (0..n).map(|i| (x[from + i] as f64 / env(from + i)) as f32).collect();
    let fft = RealFft::new(n);
    let (mut re, mut im) = (vec![0f32; n / 2 + 1], vec![0f32; n / 2 + 1]);
    fft.forward(&v, &mut re, &mut im);
    let hz = RATE / n as f64;
    let mut modulation = [0f64; 4];
    let (mut kurt, mut bands) = (0.0, Vec::new());
    let list = [(300.0, 420.0), (700.0, 950.0), (2000.0, 2500.0), (4000.0, 4900.0), (8000.0, 9700.0), (12000.0, 14000.0)];
    for (lo, hi) in list {
        let part = |quad: bool| {
            let (mut a, mut b) = (vec![0f32; n / 2 + 1], vec![0f32; n / 2 + 1]);
            for k in (lo / hz) as usize..(hi / hz) as usize {
                (a[k], b[k]) = if quad { (im[k], -re[k]) } else { (re[k], im[k]) };
            }
            let mut y = vec![0f32; n];
            fft.inverse(&mut a, &mut b, &mut y);
            y
        };
        let e: Vec<f64> = part(false).iter().zip(part(true)).map(|(a, b)| *a as f64 * *a as f64 + b as f64 * b as f64).collect();
        let m = mean(&e);
        bands.push(db(m));
        kurt += mean(&e.iter().map(|v| v * v).collect::<Vec<_>>()) / (m * m) / list.len() as f64;
        let e: Vec<f32> = e.iter().map(|v| (v / m - 1.0) as f32).collect();
        let (mut a, mut b) = (vec![0f32; n / 2 + 1], vec![0f32; n / 2 + 1]);
        fft.forward(&e, &mut a, &mut b);
        for (j, (lo, hi)) in [(1.0, 4.0), (4.0, 16.0), (16.0, 60.0), (60.0, 110.0)].into_iter().enumerate() {
            let s: f64 = ((lo / hz) as usize..(hi / hz) as usize).map(|k| (a[k] * a[k] + b[k] * b[k]) as f64).sum();
            modulation[j] += db(s / (hi - lo)) / list.len() as f64;
        }
    }
    let w = 8192;
    let small = RealFft::new(w);
    let (mut flat, mut persist) = (Vec::new(), Vec::new());
    let mut last: Option<Vec<f64>> = None;
    for f in 0..(n - w) / w {
        let p = power(&small, w, &v, (f * w + w / 2) as i64);
        let p = &p[100..2600];
        flat.push(flatness(p));
        let l: Vec<f64> = p.iter().map(|v| db(*v)).collect();
        if let Some(q) = &last {
            let (ma, mb) = (mean(&l), mean(q));
            persist.push(l.iter().zip(q).map(|(a, b)| (a - ma) * (b - mb)).sum::<f64>() / l.len() as f64 / std(&l) / std(q));
        }
        last = Some(l);
    }
    let whole = RealFft::new(2 * n);
    let mut padded = v.clone();
    padded.resize(2 * n, 0.0);
    let (mut a, mut b) = (vec![0f32; n + 1], vec![0f32; n + 1]);
    whole.forward(&padded, &mut a, &mut b);
    for (a, b) in a.iter_mut().zip(&mut b) {
        *a = *a * *a + *b * *b;
        *b = 0.0;
    }
    let mut lags = vec![0f32; 2 * n];
    whole.inverse(&mut a, &mut b, &mut lags);
    let repeat = lags[441..22050].iter().fold(0f32, |m, v| m.max(v.abs())) as f64 / lags[0] as f64;
    NoiseStats { repeat, flat: mean(&flat), persist: mean(&persist), kurt, modulation, bands }
}

fn stereo(x: &[Vec<f32>], from: usize, to: usize) -> Vec<f64> {
    let n = 2048;
    let fft = RealFft::new(n);
    let win: Vec<f32> = (0..n).map(|i| (0.5 - 0.5 * (TAU * i as f64 / n as f64).cos()) as f32).collect();
    let edges = [5, 20, 50, 100, 200, 400, 700];
    let mut acc = vec![[0f64; 4]; edges.len() - 1];
    let mut p = from;
    while p + n < to {
        let s: Vec<(Vec<f32>, Vec<f32>)> = x[..2]
            .iter()
            .map(|c| {
                let b: Vec<f32> = c[p..p + n].iter().zip(&win).map(|(a, b)| a * b).collect();
                let (mut re, mut im) = (vec![0f32; n / 2 + 1], vec![0f32; n / 2 + 1]);
                fft.forward(&b, &mut re, &mut im);
                (re, im)
            })
            .collect();
        for (a, e) in acc.iter_mut().zip(edges.windows(2)) {
            for k in e[0]..e[1] {
                let (l, r) = ((s[0].0[k] as f64, s[0].1[k] as f64), (s[1].0[k] as f64, s[1].1[k] as f64));
                a[0] += l.0 * l.0 + l.1 * l.1;
                a[1] += r.0 * r.0 + r.1 * r.1;
                a[2] += l.0 * r.0 + l.1 * r.1;
                a[3] += l.1 * r.0 - l.0 * r.1;
            }
        }
        p += n / 2;
    }
    acc.iter().map(|a| a[2] / (a[0] * a[1]).sqrt().max(1e-20)).collect()
}

fn show(v: &[(&str, f64)]) {
    println!("{}", v.iter().map(|(k, v)| format!("{k}={v:.3}")).collect::<Vec<_>>().join(" "));
}

fn synth(kind: &str, r: f64, y: &[Vec<f32>]) {
    let mut out: Vec<(&str, f64)> = Vec::new();
    let mono = &y[0];
    if matches!(kind, "vib" | "vibdrums" | "steady" | "steadydrums") {
        out.extend(tones(kind, r, mono));
    }
    if matches!(kind, "pulse" | "talk") {
        out.extend(tones(kind, r, mono).into_iter().filter(|m| m.0 != "cents_rms"));
        let c = |x: &[f32]| mean(&(0..400).filter_map(|i| crest(x, ((1.0 + i as f64 * 0.02) * r * RATE) as i64, 1024)).collect::<Vec<_>>());
        out.push(("peaky_dB", c(mono) - c(&make(kind, r)[0])));
    }
    if kind == "noise" || kind == "tail" {
        let env = |i: usize| if kind == "tail" { tail_env(i as f64 / RATE / r) } else { 1.0 };
        let (a, b) = (noise_stats(mono, env), noise_stats(&make(kind, r)[0], env));
        out.extend([("flat_dB", a.flat - b.flat), ("persist", a.persist - b.persist), ("kurt", a.kurt - b.kurt), ("repeat", a.repeat - b.repeat)]);
        for (i, n) in ["mod1-4", "mod4-16", "mod16-60", "mod60-110"].into_iter().enumerate() {
            out.push((n, a.modulation[i] - b.modulation[i]));
        }
        out.push(("lvl_dB", mean(&a.bands.iter().zip(&b.bands).map(|(a, b)| a - b).collect::<Vec<_>>())));
        out.push(("corr", mean(&stereo(y, 44100, mono.len() - 44100)) - 0.5));
    }
    if kind == "burst" {
        let (mut pre, mut late, mut core) = (0.0, 0.0, 0.0);
        let mut near = 0.0;
        let sum = |x: &[f32], a: i64, b: i64| x[a as usize..b as usize].iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
        let mut at = HIT_EVERY;
        while at < SECS - 0.3 {
            let p = (at * r * RATE) as i64;
            let best = (-600..=600).step_by(20).max_by(|a, b| sum(mono, p + a, p + a + 220).total_cmp(&sum(mono, p + b, p + b + 220))).unwrap();
            let q = p + best;
            pre += 1e-12 + sum(mono, q - 2200, q - 88);
            core += sum(mono, q - 44, q + 6000);
            near += sum(mono, q - 44, q + 441);
            late += sum(mono, q + 2205, q + 6000);
            at += HIT_EVERY;
        }
        out.extend([("pre_dB", db(pre / core)), ("first10ms", near / core), ("late_dB", db(late / core))]);
    }
    show(&out);
}

fn real(s: &wav::Audio, o: &wav::Audio, r: f64) {
    let rate = s.rate as f64;
    let mid = |a: &wav::Audio| (0..a.len()).map(|i| a.channels.iter().map(|c| c[i]).sum::<f32>()).collect::<Vec<_>>();
    let (x, y) = (mid(s), mid(o));
    let (big, med) = (RealFft::new(8192), RealFft::new(2048));
    let (mut tonal, mut phasey, mut valley) = (Vec::new(), Vec::new(), Vec::new());
    let mut t = 8192i64;
    while (t as usize) + 8192 < x.len() {
        let u = (t as f64 * r) as i64;
        let (a, b) = (power(&big, 8192, &x, t), power(&big, 8192, &y, u));
        for w in [400..700usize, 700..1100, 1100..1700, 1700..2600] {
            if mean(&a[w.clone()]) > 1e-3 && flatness(&a[w.clone()]) > -5.0 {
                tonal.push(flatness(&b[w.clone()]) - flatness(&a[w]));
            }
        }
        let (a, b) = (power(&med, 2048, &x, t), power(&med, 2048, &y, u));
        let depth = |p: &[f64], k: usize| {
            let mut v = p[k..k + 24].to_vec();
            v.sort_by(f64::total_cmp);
            db(mean(&v[..8]) + 1e-9) - db(mean(&v[20..]) + 1e-9)
        };
        for k in (10..300).step_by(24) {
            if mean(&a[k..k + 24]) > 1e-3 && depth(&a, k) < -14.0 {
                valley.push(depth(&b, k) - depth(&a, k));
            }
        }
        let peak = |z: &[f32], c: i64| (-3..=3).filter_map(|j| crest(z, c + j * 256, 1024)).fold(f64::NEG_INFINITY, f64::max);
        let (a, b) = (peak(&x, t), peak(&y, u));
        if a.is_finite() && b.is_finite() {
            phasey.push(b - a);
        }
        t += 2048;
    }
    let onsets = taut::onset::detect(std::slice::from_ref(&x), s.rate, 1.0, 4);
    let hf = |z: &[f32], a: i64, b: i64| {
        (a.max(1)..b.min(z.len() as i64)).map(|i| (z[i as usize] - z[i as usize - 1]) as f64).map(|v| v * v).sum::<f64>() + 1e-9
    };
    let ms = |v: f64| (v * rate / 1000.0) as i64;
    let mut pre = Vec::new();
    for t in onsets {
        let score = |z: &[f32], c: i64| {
            let c = (-ms(12.0)..=ms(12.0))
                .step_by(16)
                .map(|j| c + j)
                .max_by(|a, b| {
                    let g = |c: i64| hf(z, c, c + ms(4.0)) / (hf(z, c - ms(4.0), c) + 1e-6);
                    g(*a).total_cmp(&g(*b))
                })
                .unwrap();
            db(hf(z, c - ms(15.0), c - ms(1.0)) / hf(z, c, c + ms(10.0)))
        };
        let a = score(&x, t as i64);
        if a < -3.0 {
            pre.push(score(&y, (t * r) as i64) - a);
        }
    }
    let known = |v: &[f64]| if v.is_empty() { f64::NAN } else { mean(v) };
    let mut out = vec![("tonal_dB", known(&tonal)), ("valley_dB", known(&valley)), ("peaky_dB", known(&phasey)), ("pre_dB", known(&pre))];
    if s.channels.len() == 2 {
        let (a, b) = (stereo(&s.channels, 4096, x.len() - 4096), stereo(&o.channels, 4096, y.len() - 4096));
        out.push(("corr_err", mean(&a.iter().zip(&b).map(|(a, b)| (a - b).abs()).collect::<Vec<_>>())));
    }
    show(&out);
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let load = |p: &str| wav::parse(&std::fs::read(p).unwrap()).unwrap();
    match a[..] {
        ["gen", kind, r, path] => {
            let audio = wav::Audio { rate: RATE as u32, channels: make(kind, r.parse().unwrap()), speakers: None };
            wav::write(path.as_ref(), &audio, wav::Depth::Float32).unwrap();
        }
        ["synth", kind, r, path] => synth(kind, r.parse().unwrap(), &load(path).channels),
        ["real", s, o, r] => real(&load(s), &load(o), r.parse().unwrap()),
        _ => eprintln!("see the top of examples/judge.rs"),
    }
}

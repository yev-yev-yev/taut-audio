use crate::fft::RealFft;
use crate::onset;

#[derive(Clone, Copy, Debug)]
pub struct Tempo {
    pub bpm: f64,
    /// 0 to 1: share of the recording played at this tempo.
    pub steadiness: f64,
}

/// Beats of a recording and the smooth tempo curve through them.
#[derive(Clone, Debug)]
pub struct Beats {
    pub tempo: Tempo,
    /// Every beat in seconds, including the ones implied where nothing is playing.
    pub times: Vec<f64>,
    /// How clearly each beat was heard; 0 where it was only implied.
    pub weights: Vec<f64>,
    /// Beat number and time in seconds at each change of tempo, and at both ends.
    pub knots: Vec<(f64, f64)>,
}

const SLOWEST: f64 = 60.0;
const FASTEST: f64 = 200.0;
/// Preferred when several multiples of a tempo fit.
const USUAL: f64 = 110.0;
/// Ratio between neighbouring tempo candidates.
const TEMPO_STEP: f64 = 1.01;
const WINDOW_SECS: f64 = 10.0;
const STEP_SECS: f64 = 2.0;
/// Cost, in onset strengths, of a beat interval that is off by a factor of e.
const TIGHTNESS: f32 = 300.0;
/// Stiffness of the tempo curve: follows changes over about 11 beats and longer.
const STIFFNESS: f64 = 10.0;
const TOLERANCE_SECS: f64 = 0.003;
const SAME_TEMPO: f64 = 0.002;
const ON_GRID_SECS: f64 = 0.015;

pub fn detect(channels: &[Vec<f32>], rate: u32, threads: usize) -> Option<Tempo> {
    track(channels, rate, threads).map(|b| b.tempo)
}

/// Finds the beats: a tempo path through local tempo scores, then dynamic programming over onset
/// strength (Ellis 2007), then a robust piecewise-steady fit.
pub fn track(channels: &[Vec<f32>], rate: u32, threads: usize) -> Option<Beats> {
    let (flux, fps) = onset::novelty(channels, rate, threads);
    if (flux.len() as f64) < WINDOW_SECS * fps || flux.iter().all(|&v| v < 0.05) {
        return None;
    }
    let periods = tempo_path(&flux, fps)?;
    let frames = beat_frames(&flux, fps, &periods);
    if frames.len() < 8 {
        return None;
    }
    let near = (0.02 * fps) as usize;
    let heard: Vec<f64> =
        frames.iter().map(|&f| flux[f.saturating_sub(near)..(f + near).min(flux.len())].iter().fold(0f32, |a, &v| a.max(v)) as f64).collect();
    let usual = quantile(&heard, 0.75);
    let weights: Vec<f64> = heard.iter().map(|h| if *h < 0.25 * usual { 0.0 } else { (h / usual).min(1.0) }).collect();
    let times: Vec<f64> = frames
        .iter()
        .zip(&weights)
        .map(|(&f, &w)| if w > 0.0 { onset::attack(channels, rate, f as f64) / rate as f64 } else { f as f64 / fps })
        .collect();
    let (smooth, trust, noise) = smooth(&times, &weights)?;
    let knots = simplify(&smooth, &trust, TOLERANCE_SECS.max(noise));
    let tempo = overall(&smooth, &trust, &knots);
    if let Some((bpm, knots)) = one_grid(&times, &weights, 60.0 / tempo.bpm, &knots) {
        return Some(Beats { tempo: Tempo { bpm, steadiness: 1.0 }, times, weights, knots });
    }
    Some(Beats { tempo, times, weights, knots })
}

impl Beats {
    /// Source and output times in seconds that put every beat on a rigid grid at `bpm`, counted
    /// from output time 0. Up to a beat of silence comes first unless the source starts on one.
    pub fn markers(&self, bpm: f64) -> Vec<(f64, f64)> {
        // The tracked beat may be half or twice the one the caller counts.
        let beat = 60.0 / bpm / (self.tempo.bpm / bpm).log2().round().exp2();
        let k = &self.knots;
        let slope = (k[1].1 - k[0].1) / (k[1].0 - k[0].0);
        let start = k[0].0 - k[0].1 / slope;
        let first = if (start - start.round()).abs() * slope < 0.01 { start } else { start.floor() };
        let mut pts = vec![(0.0, (start - first) * beat)];
        pts.extend(k.iter().filter(|p| p.1 > 0.01).map(|p| (p.1, (p.0 - first) * beat)));
        pts
    }
}

fn quantile(v: &[f64], q: f64) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * q) as usize]
}

fn lerp(v: &[f32], at: f64) -> f32 {
    let i = (at as usize).min(v.len() - 2);
    v[i] + (at - i as f64) as f32 * (v[i + 1] - v[i])
}

/// Beat period in frames at every step of `STEP_SECS`.
fn tempo_path(flux: &[f32], fps: f64) -> Option<Vec<f64>> {
    const DECIMATE: usize = 2;
    let slow: Vec<f32> = flux.chunks_exact(DECIMATE).map(|c| c.iter().sum::<f32>() / DECIMATE as f32).collect();
    let fps = fps / DECIMATE as f64;
    let (win, step) = ((WINDOW_SECS * fps) as usize, STEP_SECS * fps);
    let n = (4 * win).next_power_of_two();
    let fft = RealFft::new(n);
    let taper: Vec<f32> = (0..win).map(|i| (std::f32::consts::PI * (i as f32 + 0.5) / win as f32).sin()).collect();
    let cells = ((FASTEST / SLOWEST).ln() / TEMPO_STEP.ln()) as usize + 1;
    let bpm = |c: f64| SLOWEST * TEMPO_STEP.powf(c);
    let steps = (slow.len() as f64 / step) as usize + 1;
    let mut score = vec![0f32; steps * cells];
    let (mut x, mut re, mut im) = (vec![0f32; n], vec![0f32; n / 2 + 1], vec![0f32; n / 2 + 1]);
    for (s, row) in score.chunks_exact_mut(cells).enumerate() {
        let at = ((s as f64 * step) as usize).saturating_sub(win / 2).min(slow.len().saturating_sub(win));
        let part = &slow[at..(at + win).min(slow.len())];
        let mean = part.iter().sum::<f32>() / part.len() as f32;
        x.fill(0.0);
        for ((x, v), w) in x.iter_mut().zip(part).zip(&taper) {
            *x = (v - mean) * w;
        }
        fft.forward(&x, &mut re, &mut im);
        for (r, i) in re.iter_mut().zip(&mut im) {
            *r = *r * *r + *i * *i;
            *i = 0.0;
        }
        let power = re.clone();
        fft.inverse(&mut re, &mut im, &mut x);
        for (c, v) in row.iter_mut().enumerate() {
            let f = bpm(c as f64) / 60.0;
            let again = |beats: f64| lerp(&x, beats * fps / f).max(0.0) / n as f32;
            // A hat between the beats repeats at half a beat too, but only faintly.
            let even = (again(1.0) / again(2.0).max(1e-9)).min(1.0).powi(3);
            let repeats = even * (again(1.0) * (again(1.0) + again(2.0) + again(4.0))).sqrt();
            let pulse = lerp(&power, f / fps * n as f64) + 0.3 * lerp(&power, 2.0 * f / fps * n as f64);
            let prior = (-0.5 * (60.0 * f / USUAL).log2().powi(2)).exp() as f32;
            *v = prior * (repeats * pulse).sqrt();
        }
    }
    let scale = score.chunks_exact(cells).map(|r| r.iter().fold(0f32, |a, &v| a.max(v))).sum::<f32>() / steps as f32;
    if scale <= 0.0 {
        return None;
    }
    const REACH: usize = 4;
    let mut total = score[..cells].to_vec();
    let mut from = vec![0usize; steps * cells];
    for s in 1..steps {
        let next: Vec<f32> = (0..cells)
            .map(|c| {
                let cost = |p: usize| total[p] - 0.03 * scale * (p.abs_diff(c) as f32).powi(2);
                let best = (c.saturating_sub(REACH)..(c + REACH + 1).min(cells)).max_by(|&a, &b| cost(a).total_cmp(&cost(b))).unwrap();
                from[s * cells + c] = best;
                cost(best) + score[s * cells + c]
            })
            .collect();
        total = next;
    }
    let mut c = (0..cells).max_by(|&a, &b| total[a].total_cmp(&total[b]))?;
    let mut path = vec![0.0; steps];
    for s in (0..steps).rev() {
        let row = &score[s * cells..][..cells];
        let mut fine = c as f64;
        if c > 0 && c + 1 < cells {
            let (a, b, d) = (row[c - 1], row[c], row[c + 1]);
            if a - 2.0 * b + d < 0.0 {
                fine += (0.5 * (a - d) / (a - 2.0 * b + d)).clamp(-0.5, 0.5) as f64;
            }
        }
        path[s] = 60.0 * fps * DECIMATE as f64 / bpm(fine);
        c = from[s * cells + c];
    }
    Some(path)
}

/// The sequence of frames that best trades onset strength for regular spacing.
fn beat_frames(flux: &[f32], fps: f64, periods: &[f64]) -> Vec<usize> {
    let mean = flux.iter().sum::<f32>() / flux.len() as f32;
    let dev = (flux.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / flux.len() as f32).sqrt();
    let reach = (0.02 * fps) as usize;
    let blur: Vec<f32> = (0..=2 * reach).map(|i| (-0.5 * ((i as f32 - reach as f32) / (0.4 * reach as f32)).powi(2)).exp()).collect();
    let mut strength = vec![0f32; flux.len()];
    for i in reach..flux.len().saturating_sub(reach) {
        strength[i] = flux[i - reach..=i + reach].iter().zip(&blur).map(|(v, b)| v * b).sum::<f32>() / dev / 2.5;
    }
    let mut total = strength.clone();
    let mut from = vec![usize::MAX; flux.len()];
    let mut cost: Vec<f32> = Vec::new();
    let (mut lo, mut last) = (0, 0.0);
    for i in 0..flux.len() {
        let at = (i as f64 / fps / STEP_SECS).min(periods.len() as f64 - 1.0);
        let (s, t) = (at as usize, at.fract());
        let period = periods[s] + t * (periods[(s + 1).min(periods.len() - 1)] - periods[s]);
        if (period - last).abs() > 0.002 * period {
            last = period;
            lo = (0.75 * period) as usize;
            cost = (lo..(1.33 * period) as usize).map(|d| TIGHTNESS * (d as f64 / period).ln().powi(2) as f32).collect();
        }
        let mut best = f32::MIN;
        for (j, c) in cost.iter().enumerate().take((i + 1).saturating_sub(lo)) {
            let v = total[i - lo - j] - c;
            if v > best {
                best = v;
                from[i] = i - lo - j;
            }
        }
        if best > f32::MIN {
            total[i] += best;
        }
    }
    let tail = flux.len().saturating_sub((1.33 * last) as usize);
    let mut at = (tail..flux.len()).max_by(|&a, &b| total[a].total_cmp(&total[b])).unwrap_or(0);
    let mut beats = vec![at];
    while from[at] != usize::MAX {
        at = from[at];
        beats.push(at);
    }
    beats.reverse();
    beats
}

/// Smooths beat times, ignoring outliers. Returns the curve, the weight each beat ended up with and
/// the error to expect from timing noise.
fn smooth(times: &[f64], weights: &[f64]) -> Option<(Vec<f64>, Vec<f64>, f64)> {
    if weights.iter().filter(|&&w| w > 0.0).count() < 4 {
        return None;
    }
    let mut trust = weights.to_vec();
    let mut noise = 0.0;
    let mut curve = Vec::new();
    for _ in 0..6 {
        curve = whittaker(times, &trust);
        let off: Vec<f64> = times.iter().zip(&curve).map(|(t, c)| (t - c).abs()).collect();
        let kept: Vec<f64> = off.iter().zip(weights).filter(|(_, w)| **w > 0.0).map(|(o, _)| *o).collect();
        noise = 1.48 * quantile(&kept, 0.5);
        let limit = (4.0 * noise).max(0.03);
        for ((t, w), o) in trust.iter_mut().zip(weights).zip(&off) {
            *t = w * (1.0 - (o / limit).powi(2)).max(0.0).powi(2);
        }
    }
    Some((curve, trust, noise))
}

/// Minimises weighted squared error plus squared second differences.
fn whittaker(y: &[f64], w: &[f64]) -> Vec<f64> {
    let n = y.len();
    let (mut d, mut e, mut f) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    for i in 0..n {
        d[i] = w[i] + 1e-9;
    }
    for i in 0..n - 2 {
        for (a, ca) in [1.0, -2.0, 1.0].iter().enumerate() {
            d[i + a] += STIFFNESS * ca * ca;
        }
        e[i] -= 2.0 * STIFFNESS;
        e[i + 1] -= 2.0 * STIFFNESS;
        f[i] += STIFFNESS;
    }
    let mut z: Vec<f64> = y.iter().zip(w).map(|(y, w)| y * (w + 1e-9)).collect();
    for i in 0..n {
        let (e0, f0) = (e[i] / d[i], f[i] / d[i]);
        if i + 1 < n {
            d[i + 1] -= e0 * e[i];
            e[i + 1] -= e0 * f[i];
            z[i + 1] -= e0 * z[i];
        }
        if i + 2 < n {
            d[i + 2] -= f0 * f[i];
            z[i + 2] -= f0 * z[i];
        }
        z[i] /= d[i];
        (e[i], f[i]) = (e0, f0);
    }
    for i in (0..n).rev() {
        if i + 1 < n {
            z[i] -= e[i] * z[i + 1];
        }
        if i + 2 < n {
            z[i] -= f[i] * z[i + 2];
        }
    }
    z
}

/// Fewest straight pieces that follow `curve` to within `tolerance` seconds.
fn simplify(curve: &[f64], trust: &[f64], tolerance: f64) -> Vec<(f64, f64)> {
    let heard = |i: &usize| trust[*i] > 0.0;
    let n = curve.len();
    let first = (0..n).find(heard).unwrap_or(0);
    let last = (0..n).rev().find(heard).unwrap_or(n - 1);
    let worst = |knots: &[usize]| {
        let fit = broken_line(curve, trust, knots);
        let mut worst = (tolerance, None);
        for (k, v) in knots.windows(2).zip(fit.windows(2)) {
            for i in k[0]..=k[1] {
                let line = v[0] + (v[1] - v[0]) * (i - k[0]) as f64 / (k[1] - k[0]) as f64;
                let off = (curve[i] - line).abs();
                if trust[i] > 0.0 && off > worst.0 && i >= k[0] + 4 && i + 4 <= k[1] {
                    worst = (off, Some(i));
                }
            }
        }
        worst.1
    };
    let mut knots = vec![first, last];
    while let Some(i) = worst(&knots) {
        knots.insert(knots.partition_point(|&k| k < i), i);
    }
    let mut j = 1;
    while j + 1 < knots.len() {
        let k = knots.remove(j);
        if worst(&knots).is_some() {
            knots.insert(j, k);
            j += 1;
        }
    }
    let fit = broken_line(curve, trust, &knots);
    knots.iter().zip(fit).map(|(&k, t)| (k as f64, t)).collect()
}

/// Least-squares values at `knots` of a continuous piecewise-linear fit to `y`.
fn broken_line(y: &[f64], w: &[f64], knots: &[usize]) -> Vec<f64> {
    let m = knots.len();
    let (mut d, mut e, mut z) = (vec![0.0; m], vec![0.0; m], vec![0.0; m]);
    for (j, k) in knots.windows(2).enumerate() {
        for i in k[0]..k[1] + usize::from(j + 2 == m) {
            let b = (i - k[0]) as f64 / (k[1] - k[0]) as f64;
            let (a, w) = (1.0 - b, w[i] + 1e-6);
            d[j] += w * a * a;
            e[j] += w * a * b;
            d[j + 1] += w * b * b;
            z[j] += w * a * y[i];
            z[j + 1] += w * b * y[i];
        }
    }
    for j in 1..m {
        let r = e[j - 1] / d[j - 1];
        d[j] -= r * e[j - 1];
        z[j] -= r * z[j - 1];
    }
    z[m - 1] /= d[m - 1];
    for j in (0..m - 1).rev() {
        z[j] = (z[j] - e[j] * z[j + 1]) / d[j];
    }
    z
}

/// Fits a single unbroken grid, if both ends and most of the clear beats lie on one. Breakdowns where
/// tracking wandered off are bridged. Returns the tempo and the grid's end points.
fn one_grid(times: &[f64], weights: &[f64], period: f64, knots: &[(f64, f64)]) -> Option<(f64, Vec<(f64, f64)>)> {
    let clear: Vec<(f64, f64)> = times.iter().zip(weights).filter(|p| *p.1 > 0.0).map(|(t, w)| (*t, *w)).collect();
    let steady = |k: &&[(f64, f64)]| ((k[1].1 - k[0].1) / (k[1].0 - k[0].0) / period - 1.0).abs() < SAME_TEMPO;
    let anchor = knots.windows(2).filter(steady).max_by(|a, b| (a[1].0 - a[0].0).total_cmp(&(b[1].0 - b[0].0)))?;
    let (mut origin, mut period) = (0.5 * (anchor[0].1 + anchor[1].1) - period * (0.5 * (anchor[1].0 - anchor[0].0)).round(), period);
    if ((anchor[1].0 - anchor[0].0) as usize) % 2 == 1 {
        origin += 0.5 * period;
    }
    let off = |t: f64, origin: f64, period: f64| t - origin - period * ((t - origin) / period).round();
    for _ in 0..4 {
        let (mut s, mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for &(t, w) in clear.iter().filter(|p| off(p.0, origin, period).abs() < ON_GRID_SECS) {
            let k = ((t - origin) / period).round();
            s += w;
            sx += w * k;
            sy += w * t;
            sxx += w * k * k;
            sxy += w * k * t;
        }
        let det = s * sxx - sx * sx;
        if det <= 0.0 {
            return None;
        }
        period = (s * sxy - sx * sy) / det;
        origin = (sy - period * sx) / s;
    }
    let share = |part: &[(f64, f64)]| {
        let on: f64 = part.iter().filter(|p| off(p.0, origin, period).abs() < ON_GRID_SECS).map(|p| p.1).sum();
        on / part.iter().map(|p| p.1).sum::<f64>()
    };
    let end = clear.len().min(32);
    if share(&clear) < 0.7 || share(&clear[..end]) < 0.7 || share(&clear[clear.len() - end..]) < 0.7 {
        return None;
    }
    let last = ((times[times.len() - 1] - origin) / period).round();
    let first = ((times[0] - origin) / period).round();
    Some((60.0 / period, vec![(0.0, origin + first * period), (last - first, origin + last * period)]))
}

/// The most common tempo, measured only over the pieces that share it.
fn overall(curve: &[f64], trust: &[f64], knots: &[(f64, f64)]) -> Tempo {
    let mut pieces: Vec<(f64, f64, usize)> =
        knots.windows(2).enumerate().map(|(i, k)| ((k[1].1 - k[0].1) / (k[1].0 - k[0].0), k[1].1 - k[0].1, i)).collect();
    pieces.sort_by(|a, b| a.0.total_cmp(&b.0));
    let whole: f64 = pieces.iter().map(|p| p.1).sum();
    let mut seen = 0.0;
    let middle = pieces.iter().find(|p| {
        seen += p.1;
        seen >= 0.5 * whole
    });
    let period = middle.map_or(0.5, |p| p.0);
    let same: Vec<_> = pieces.iter().filter(|p| (p.0 / period - 1.0).abs() < SAME_TEMPO).collect();
    let (mut sxy, mut sxx) = (0.0, 0.0);
    for p in &same {
        let r = knots[p.2].0 as usize..=knots[p.2 + 1].0 as usize;
        let total: f64 = r.clone().map(|i| trust[i]).sum::<f64>().max(1e-9);
        let mx = r.clone().map(|i| trust[i] * i as f64).sum::<f64>() / total;
        let my = r.clone().map(|i| trust[i] * curve[i]).sum::<f64>() / total;
        for i in r {
            sxy += trust[i] * (i as f64 - mx) * (curve[i] - my);
            sxx += trust[i] * (i as f64 - mx).powi(2);
        }
    }
    let bpm = 60.0 * if sxy > 0.0 { sxx / sxy } else { 1.0 / period };
    Tempo { bpm, steadiness: same.iter().map(|p| p.1).sum::<f64>() / whole }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    #[derive(Clone, Copy, PartialEq)]
    enum Kit {
        KickHat,
        Backbeat,
        Swing,
    }

    fn hit(x: &mut [f32], t: f64, gain: f64, f: impl Fn(usize, f64) -> f64) {
        let at = (t * 44100.0) as usize;
        for (i, x) in x.iter_mut().skip(at).take(9000).enumerate() {
            *x += (gain * f(i, i as f64 / 44100.0)) as f32;
        }
    }

    /// Drums whose tempo follows `bpm`, silent where `plays` is false, with the true beat times.
    fn drums(kit: Kit, bpm: impl Fn(f64) -> f64, plays: impl Fn(usize) -> bool, jitter: f64, secs: f64) -> (Vec<Vec<f32>>, Vec<f64>) {
        let mut x = vec![0f32; (secs * 44100.0) as usize];
        let kick = |_: usize, s: f64| (TAU * 60.0 * s).sin() * (-s * 25.0).exp();
        let noise = |i: usize| (i * 7919 % 1009) as f64 / 504.5 - 1.0;
        let hat = |i: usize, s: f64| 0.3 * noise(i) * (-s * 150.0).exp();
        let snare = |i: usize, s: f64| 0.5 * noise(i) * (-s * 35.0).exp() + 0.4 * (TAU * 190.0 * s).sin() * (-s * 30.0).exp();
        let mut seed = 1u32;
        let mut late = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            jitter * (seed as f64 / 2f64.powi(31) - 1.0)
        };
        let (mut t, mut n, mut beats) = (0.3, 0, Vec::new());
        while t + 1.5 < secs {
            let beat = 60.0 / bpm(t);
            if plays(n) {
                beats.push(t);
                let off = t + beat * if kit == Kit::Swing { 0.64 } else { 0.5 };
                if kit == Kit::KickHat || n % 2 == 0 {
                    hit(&mut x, t + late(), 1.0, kick);
                } else {
                    hit(&mut x, t + late(), 0.8, snare);
                }
                hit(&mut x, off + late(), 1.0, hat);
                if kit != Kit::KickHat {
                    hit(&mut x, t + late(), 1.0, hat);
                }
                if kit == Kit::Backbeat && n % 8 == 2 {
                    hit(&mut x, off + late(), 0.8, kick);
                }
            }
            t += beat;
            n += 1;
        }
        (vec![x], beats)
    }

    /// Largest and typical distance from a true beat's place on the output grid to the nearest grid line.
    fn grid_error(b: &Beats, truth: &[f64], bpm: f64) -> (f64, f64) {
        let map = crate::timemap::TimeMap::new(b.markers(bpm)).unwrap();
        let off: Vec<f64> = truth.iter().map(|&t| map.forward(t) * bpm / 60.0).map(|p| (p - p.round()).abs() * 60.0 / bpm).collect();
        (quantile(&off, 1.0), quantile(&off, 0.5))
    }

    #[test]
    fn finds_steady_tempos() {
        for kit in [Kit::KickHat, Kit::Backbeat, Kit::Swing] {
            for bpm in [84.0, 101.37, 124.0, 128.0, 140.5, 172.0, 180.0] {
                let (x, truth) = drums(kit, |_| bpm, |_| true, 0.004, 60.0);
                let b = track(&x, 44100, 4).unwrap();
                assert!((b.tempo.bpm - bpm).abs() < 0.01, "{bpm}: {:?}", b.tempo);
                assert!(b.tempo.steadiness > 0.99 && b.knots.len() == 2, "{bpm}: {:?}", b.tempo);
                assert!(grid_error(&b, &truth, bpm).0 < 0.004, "{bpm}");
            }
        }
    }

    #[test]
    fn straightens_drift_ramps_and_gaps() {
        for kit in [Kit::KickHat, Kit::Backbeat, Kit::Swing] {
            for bpm in [95.0, 120.0, 165.0] {
                let drift = |t: f64| bpm * (1.0 + 0.03 * (t / 9.0).sin() + 0.01 * (t / 3.1).sin());
                let gaps = |n: usize| n > 8 && n % 5 != 3 && !(80..112).contains(&n);
                let takes = [
                    drums(kit, drift, |_| true, 0.004, 120.0),
                    drums(kit, |t| bpm * (1.0 + t / 1200.0), |_| true, 0.004, 120.0),
                    drums(kit, |t| bpm * (1.0 + 0.02 * (t / 15.0).sin()), gaps, 0.004, 120.0),
                ];
                for (i, (x, truth)) in takes.iter().enumerate() {
                    let b = track(x, 44100, 4).unwrap();
                    let (worst, typical) = grid_error(&b, truth, bpm);
                    assert!(b.tempo.steadiness < 0.5, "{bpm} take {i}: {:?}", b.tempo);
                    assert!(worst < 0.02 && typical < 0.004, "{bpm} take {i}: {worst} {typical}");
                }
            }
        }
    }

    #[test]
    fn bridges_breakdowns_and_ignores_silence() {
        let (x, truth) = drums(Kit::Backbeat, |_| 123.0, |n| n > 20 && !(60..140).contains(&n), 0.004, 120.0);
        let b = track(&x, 44100, 4).unwrap();
        assert!((b.tempo.bpm - 123.0).abs() < 0.01 && b.knots.len() == 2, "{:?}", b.tempo);
        assert!(grid_error(&b, &truth, 100.0).0 < 0.005);
        assert!(detect(&[vec![0.0; 44100 * 40]], 44100, 4).is_none());
        assert!(detect(&[vec![0.1; 1000]], 44100, 4).is_none());
    }
}

use crate::fft::RealFft;
use crate::timemap::TimeMap;
use crate::vmath::*;
use std::f32::consts::{PI, TAU};

const DISP: usize = 64;
/// Hops by which the correction in `handover` reaches past a frame.
pub const REACH: usize = 3;
pub const HANDOVER: usize = 2 * REACH + 1;
/// Half-width of a crossover, relative to its frequency.
const EDGE: f32 = 0.15;
/// Energy rise (6 dB) across an onset that marks a bin as belonging to the new sound.
const FRESH_GAIN: f32 = 1.4;

pub struct Frame {
    /// Centre in the output, in samples.
    pub ts: f64,
    /// Centre in the source.
    pub ta: i64,
    /// Source centre of the preceding frame.
    pub prev: Option<i64>,
    pub onset: Option<i64>,
    /// Continues the last frame's waveform as it is, so it keeps its source phase.
    pub held: bool,
}

/// Everything known about one frame in one band; spectra hold all channels back to back.
pub struct Spectra {
    pub re: Vec<f32>,
    pub im: Vec<f32>,
    pub energy: Vec<f32>,
    /// Rotation change since the previous frame, per bin.
    pub advance: Vec<f32>,
    /// Rotation change from each bin to the next.
    pub slope: Vec<f32>,
    /// Bins to restart at the source phase; empty when there is no onset.
    pub fresh: Vec<bool>,
    pub held: bool,
    /// At an onset, the energy after it over the whole spectrum, and whether each bin is new.
    pub whole: Vec<(f32, bool)>,
}

impl Spectra {
    pub fn new(bins: usize, channels: usize) -> Self {
        Self {
            re: vec![0.0; bins * channels],
            im: vec![0.0; bins * channels],
            energy: vec![0.0; bins],
            advance: vec![0.0; bins],
            slope: vec![0.0; bins],
            fresh: Vec::with_capacity(bins),
            held: false,
            whole: Vec::new(),
        }
    }
}

pub struct Scratch {
    buf: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    a: Vec<f32>,
    b: Vec<f32>,
    last: Vec<(Vec<f32>, Vec<f32>)>,
}

/// One STFT resolution and the slice of the spectrum it is responsible for.
pub struct BandPlan {
    pub n: usize,
    fft: RealFft,
    win: Vec<f32>,
    /// Gains around attacks, and what to add to them elsewhere.
    attack: Vec<f32>,
    calm: Vec<f32>,
    pub k0: usize,
    k1: usize,
}

impl BandPlan {
    /// The band of an `n`-point window below (`low`) or above the crossovers for attacks and calm.
    pub fn new(n: usize, low: bool, split: [f32; 2], hop: usize, rate: u32) -> Self {
        let win: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos()).collect();
        let ola: f32 = win.iter().step_by(hop).map(|w| w * w).sum();
        let fft = RealFft::new(n);
        let scale = fft.roundtrip_scale() / ola;
        let hz = rate as f32 / n as f32;
        let gains = |at: f32| -> Vec<f32> {
            let gain = |k: usize| {
                let x = ((k as f32 * hz / at - 1.0 + EDGE) / (2.0 * EDGE)).clamp(0.0, 1.0);
                let up = 0.5 - 0.5 * (PI * x).cos();
                scale * if low { 1.0 - up } else { up }
            };
            (0..=n / 2).map(gain).collect()
        };
        let [attack, mut calm] = split.map(gains);
        let used = |k: &usize| attack[*k] > 0.0 || calm[*k] > 0.0;
        let k0 = (0..=n / 2).find(used).unwrap_or(0);
        let k1 = (0..=n / 2).rfind(used).map_or(0, |k| k + 1);
        calm.iter_mut().zip(&attack).for_each(|(c, a)| *c -= a);
        Self { n, fft, win, attack, calm, k0, k1 }
    }

    pub fn bins(&self) -> usize {
        self.k1 - self.k0
    }

    /// How many bins the band below still has a part in around attacks.
    pub fn lower_share(&self) -> usize {
        self.attack[self.k0..self.k1].iter().take_while(|&&g| g < 0.9 * self.attack[self.k1 - 1]).count()
    }

    pub fn scratch(&self, channels: usize) -> Scratch {
        let z = |n: usize| vec![0f32; n];
        let (nb, full) = (self.bins(), self.n / 2 + 1);
        Scratch { buf: z(self.n), re: z(full), im: z(full), a: z(nb), b: z(nb), last: vec![(z(nb), z(nb)); channels] }
    }

    /// Windowed FFT centred on `at`, with phase referenced to the centre.
    fn transform(&self, x: &[f32], at: i64, s: &mut Scratch) {
        let (n, h) = (self.n, self.n / 2);
        let start = at - h as i64;
        let (right, left) = s.buf.split_at_mut(h);
        if start >= 0 && start as usize + n <= x.len() {
            let x = &x[start as usize..][..n];
            window(&x[..h], &self.win[..h], left);
            window(&x[h..], &self.win[h..], right);
        } else {
            let sample = |i: usize| usize::try_from(start + i as i64).ok().and_then(|p| x.get(p)).copied().unwrap_or(0.0);
            for i in 0..h {
                left[i] = sample(i) * self.win[i];
                right[i] = sample(h + i) * self.win[h + i];
            }
        }
        self.fft.forward(&s.buf, &mut s.re, &mut s.im);
    }

    /// Fills `out` for consecutive `frames`, and `before` with the energy of the frame preceding them.
    pub fn analyse(&self, x: &[Vec<f32>], frames: &[Frame], hop: usize, map: &TimeMap, out: &mut [Spectra], before: &mut [f32], s: &mut Scratch) {
        let (nb, bins) = (self.bins(), self.k0..self.k1);
        before.fill(0.0);
        if let Some(prev) = frames[0].prev {
            for (c, x) in x.iter().enumerate() {
                self.transform(x, prev, s);
                let (r, i) = (&s.re[bins.clone()], &s.im[bins.clone()]);
                add_energy(r, i, before);
                s.last[c].0.copy_from_slice(r);
                s.last[c].1.copy_from_slice(i);
            }
        }
        for (f, o) in frames.iter().zip(out) {
            let back = f.ta - hop as i64;
            if f.prev.is_none_or(|p| p == back) {
                o.advance.fill(0.0);
            } else {
                s.a.fill(0.0);
                s.b.fill(0.0);
                for (c, x) in x.iter().enumerate() {
                    self.transform(x, back, s);
                    let last = (&s.last[c].0[..], &s.last[c].1[..]);
                    add_cross(last, (&s.re[bins.clone()], &s.im[bins.clone()]), (&mut s.a, &mut s.b));
                }
                atan2_slice(&s.b, &s.a, &mut o.advance);
            }
            o.energy.fill(0.0);
            s.a.fill(0.0);
            s.b.fill(0.0);
            for (c, x) in x.iter().enumerate() {
                self.transform(x, f.ta, s);
                let (r, i) = (&s.re[bins.clone()], &s.im[bins.clone()]);
                add_energy(r, i, &mut o.energy);
                add_cross((&r[1..], &i[1..]), (r, i), (&mut s.a[..nb - 1], &mut s.b[..nb - 1]));
                o.re[c * nb..][..nb].copy_from_slice(r);
                o.im[c * nb..][..nb].copy_from_slice(i);
                s.last[c].0.copy_from_slice(r);
                s.last[c].1.copy_from_slice(i);
            }
            atan2_slice(&s.b, &s.a, &mut o.slope);
            self.warp_slope(f, map, &mut o.slope);
            o.fresh.clear();
            o.whole.clear();
            o.held = f.held;
            if let Some(t) = f.onset {
                self.find_fresh(x, t, s, o);
            }
        }
    }

    /// Nudges `theta` towards the rotation that brings each source frame closest to the first
    /// pass `y`, where `at` is the frame's centre. All channels share the result.
    pub fn refine(&self, y: &[Vec<f32>], at: i64, sp: &Spectra, theta: &mut [f32], s: &mut Scratch) {
        let (nb, bins) = (self.bins(), self.k0..self.k1);
        s.last[0].0.fill(0.0);
        s.last[0].1.fill(0.0);
        for (c, y) in y.iter().enumerate() {
            self.transform(y, at, s);
            let source = (&sp.re[c * nb..][..nb], &sp.im[c * nb..][..nb]);
            let (re, im) = &mut s.last[0];
            add_cross((&s.re[bins.clone()], &s.im[bins.clone()]), source, (re, im));
        }
        sin_cos_slice(theta, &mut s.a, &mut s.b);
        let (re, im) = &mut s.last[0];
        anchor(&sp.energy, (&s.b, &s.a), (re, im));
        atan2_slice(im, re, theta);
    }

    /// Marks bins whose energy after the onset at `t` swamps what was there before.
    fn find_fresh(&self, x: &[Vec<f32>], t: i64, s: &mut Scratch, sp: &mut Spectra) {
        let side = (self.n / 4) as i64;
        let all = self.n / 2 + 1;
        let (mut old, mut new) = (vec![0f32; all], vec![0f32; all]);
        for x in x {
            self.transform(x, t - side, s);
            add_energy(&s.re, &s.im, &mut old);
            self.transform(x, t + side, s);
            add_energy(&s.re, &s.im, &mut new);
        }
        let smooth = |e: &[f32], k: usize| e[k.saturating_sub(1)..(k + 2).min(all)].iter().sum::<f32>();
        sp.whole.extend((0..all).map(|k| (new[k], smooth(&new, k) > FRESH_GAIN * smooth(&old, k))));
        sp.fresh.extend(sp.whole[self.k0..self.k1].iter().map(|w| w.1));
    }

    /// Unmarks bins of this short window whose loudest partial, as the `long` window sees it, was
    /// already sounding. Short windows cannot tell a held note from a hit on top of it.
    pub fn spare_partials(&self, long: &BandPlan, seen: &Spectra, sp: &mut Spectra) {
        if sp.fresh.is_empty() || seen.whole.is_empty() {
            return;
        }
        let ratio = long.n / self.n;
        for (k, fresh) in sp.fresh.iter_mut().enumerate() {
            let mid = (k + self.k0) * ratio;
            let near = &seen.whole[mid.saturating_sub(ratio)..(mid + ratio + 1).min(seen.whole.len())];
            let loudest = near.iter().max_by(|a, b| a.0.total_cmp(&b.0));
            *fresh &= loudest.is_none_or(|l| l.1);
        }
    }

    /// Turns the phase step between neighbouring bins (a time offset from the frame centre)
    /// into the extra step that moves that offset to where the map wants it.
    fn warp_slope(&self, f: &Frame, map: &TimeMap, slope: &mut [f32]) {
        let h = self.n as f64 / 2.0;
        let mut shift = [0f32; DISP + 2];
        let mut any = false;
        for (i, s) in shift.iter_mut().enumerate() {
            let d = (i.min(DISP) as f64 / DISP as f64 * 2.0 - 1.0) * h;
            let o = (map.forward(f.ta as f64 + d) - f.ts).clamp(-h, h);
            // Offsets this far out are side lobes, not events; warping them smears steady tones.
            let edge = ((1.0 - d.abs() / h) * 2.5).clamp(0.0, 1.0);
            let v = (o - d) / h * edge;
            any |= v.abs() * h > 1.0;
            *s = v as f32 * -PI;
        }
        if !any {
            slope.fill(0.0);
            return;
        }
        for v in slope.iter_mut() {
            let p = (0.5 - *v * (0.5 / PI)).clamp(0.0, 1.0) * DISP as f32;
            let i = p as usize;
            let t = p - i as f32;
            *v = shift[i] + t * (shift[i + 1] - shift[i]);
        }
    }

    /// Rotates a frame by `theta` and overlap-adds it at `start` in every channel of `out`,
    /// with the crossover `calm` of the way from its place around attacks to its usual one.
    pub fn synthesise(&self, sp: &Spectra, theta: &[f32], calm: f32, start: usize, out: &mut [Vec<f32>], s: &mut Scratch) {
        let (nb, n, h, bins) = (self.bins(), self.n, self.n / 2, self.k0..self.k1);
        let (sin, cos) = (&mut s.a, &mut s.b);
        sin_cos_slice(theta, sin, cos);
        let gains = self.attack[bins.clone()].iter().zip(&self.calm[bins.clone()]);
        for ((s, c), (a, b)) in sin.iter_mut().zip(cos.iter_mut()).zip(gains) {
            let g = a + calm * b;
            *s *= g;
            *c *= g;
        }
        for (c, out) in out.iter_mut().enumerate() {
            let x = (&sp.re[c * nb..][..nb], &sp.im[c * nb..][..nb]);
            s.re.fill(0.0);
            s.im.fill(0.0);
            mul_complex(x, (cos, sin), (&mut s.re[bins.clone()], &mut s.im[bins.clone()]));
            self.fft.inverse(&mut s.re, &mut s.im, &mut s.buf);
            let (left, right) = out[start..start + n].split_at_mut(h);
            add_windowed(&s.buf[h..], &self.win[..h], left);
            add_windowed(&s.buf[..h], &self.win[h..], right);
        }
    }
}

/// Weights of neighbouring `short` frames that overlap-add to the shape of one `long` frame, by
/// least squares. Spreading a gain change this way keeps the sum of the two bands constant.
pub fn handover(long: &BandPlan, short: &BandPlan, hop: usize) -> [f32; HANDOVER] {
    let shape = |p: &BandPlan, t: i64| -> f64 {
        let i = usize::try_from(t + p.n as i64 / 2).ok();
        i.and_then(|i| p.win.get(i)).map_or(0.0, |&w| (w as f64).powi(2) / p.n as f64)
    };
    let mut m = [[0f64; HANDOVER + 1]; HANDOVER];
    let h = long.n as i64 / 2;
    for t in -h..h {
        let near: [f64; HANDOVER] = std::array::from_fn(|i| shape(short, t - (i as i64 - REACH as i64) * hop as i64));
        let goal = shape(long, t);
        for (row, a) in m.iter_mut().zip(near) {
            row.iter_mut().zip(near.iter().chain([&goal])).for_each(|(v, b)| *v += a * b);
        }
    }
    for i in 0..HANDOVER {
        let pivot = m[i];
        for (_, row) in m.iter_mut().enumerate().filter(|(r, _)| *r != i) {
            let q = row[i] / pivot[i];
            row.iter_mut().zip(pivot).for_each(|(v, p)| *v -= q * p);
        }
    }
    let k: [f64; HANDOVER] = std::array::from_fn(|i| m[i][HANDOVER] / m[i][i]);
    let sum: f64 = k.iter().sum();
    k.map(|v| (v / sum) as f32)
}

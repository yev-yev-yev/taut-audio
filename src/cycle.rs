use crate::vmath::dot;

const REACH_MS: f64 = 6.5;
const ONSET_MS: f64 = 60.0;
/// How alike two stretches of sound must be for one to continue the other.
const LIKENESS: f32 = 0.3;
/// How far a voice may stray from its place in time, and the shortest piece worth skipping or repeating.
const STRAY_MS: f64 = 16.0;
const SHORTEST_MS: f64 = 2.0;
/// Costs of a skip on top of how badly it matches: always, and within reach of an attack.
const SKIP_COST: f32 = 0.03;
const ATTACK_COST: f32 = 0.15;
const ATTACK_MS: f64 = 30.0;
const STRAY_COST: f32 = 0.002;
/// Frames planned at a time, which bounds memory.
const PLANNED: usize = 4096;
/// Kurtosis of the brightened signal above which it counts as a pulse train.
const PULSED: f32 = 7.0;
/// The same for the highs of a mix, to start and to carry on. Steady tones measure 3 or less, and
/// would wobble if they were not tracked exactly.
const PULSED_MIX: f32 = 3.5;
const PULSED_STILL: f32 = 3.0;

/// Share of the sounding time that is a single train of pulses: high for a solo voice, low for music.
pub fn voicing(x: &[Vec<f32>], rate: u32) -> f32 {
    let (low, step) = brighten(x, rate);
    let low = Track::new(low);
    let per_ms = rate as f64 / 1000.0 / step as f64;
    let n = (46.0 * per_ms) as i64;
    let (shortest, longest) = ((2.5 * per_ms) as i64, (14.0 * per_ms) as i64);
    let blocks: Vec<&[f32]> = low.x.chunks_exact(n as usize).collect();
    let loud = blocks.iter().map(|b| dot(b, b)).sum::<f32>() / blocks.len().max(1) as f32 * 0.1;
    let (mut heard, mut voiced) = (0, 0);
    for (i, _) in blocks.iter().enumerate().filter(|(_, b)| dot(b, b) > loud.max(1e-9)) {
        heard += 1;
        let at = i as i64 * n;
        let mid = (shortest + longest) / 2;
        voiced += (pulsed(&low.x, at, n, PULSED) && low.closest(at, at + mid, n, mid - shortest, 0.5).is_some()) as usize;
    }
    voiced as f32 / heard.max(1) as f32
}

/// Source position of every frame. Frames move by up to half a pitch period to continue the waveform
/// of the frame before; those are marked `true`. Only pulse trains count.
pub fn align(x: &[Vec<f32>], rate: u32, hop: usize, onsets: &[f64], nominal: impl Iterator<Item = i64>) -> Vec<(i64, bool)> {
    let scale = crate::stretch::rate_scale(rate);
    let (low, step) = brighten(x, rate);
    let (low, full) = (Track::new(low), Track::new(brighten_by(x, 1)));
    let (step, hop, half) = (step as i64, hop as i64, 32 * scale as i64);
    let reach = (REACH_MS * rate as f64 / 1000.0) as i64 / step;
    let quiet = ONSET_MS * rate as f64 / 1000.0;
    let mut prev = None;
    let mut held = false;
    let place = |at: i64| {
        let struck = onsets.get(onsets.partition_point(|&o| o < at as f64 - quiet)).is_some_and(|&o| o < at as f64 + quiet);
        let found = prev.filter(|&p| !struck && at - p != hop).and_then(|p: i64| {
            let (from, to, n) = ((p - half) / step, (at - hop - half) / step, 2 * half / step);
            if !pulsed(&low.x, from, n, if held { PULSED_STILL } else { PULSED_MIX }) {
                return None;
            }
            let near = at + step * low.closest(from, to, n, reach, LIKENESS)?;
            Some(near + full.closest(p - half, near - hop - half, 2 * half, step, 0.0).unwrap_or(0))
        });
        let to = found.unwrap_or(at);
        prev = Some(to);
        held = found.is_some();
        (to, found.is_some())
    };
    nominal.map(place).collect()
}

/// Source position of every frame of a solo voice, which plays as it is apart from skipping or
/// repeating short pieces. The pieces are chosen together, to be the least noticeable.
pub fn follow(x: &[Vec<f32>], rate: u32, hop: usize, onsets: &[f64], nominal: &[i64]) -> Vec<(i64, bool)> {
    let scale = crate::stretch::rate_scale(rate);
    let (low, step) = brighten(x, rate);
    let (low, full, step) = (Track::new(low), Track::new(brighten_by(x, 1)), step as i64);
    let (hop, half) = (hop as i64, 64 * scale as i64);
    let planner = Planner::new(x, rate, hop, half, onsets);
    let mut out: Vec<(i64, bool)> = nominal.first().map(|&n| (n, false)).into_iter().collect();
    for from in (1..nominal.len()).step_by(PLANNED) {
        let mut at = out[from - 1].0;
        let skips = planner.plan(at, &nominal[from - 1..(from + PLANNED).min(nominal.len())]);
        for skip in skips {
            let (p, mut held) = (at, true);
            at += hop + skip;
            if skip != 0 {
                let (from, to, n) = ((p - half) / step, (at - hop - half) / step, 2 * half / step);
                let near = low.closest(from, to, n, planner.grid / step + 1, LIKENESS);
                held = near.is_some();
                at += step * near.unwrap_or(0);
                at += full.closest(p - half, at - hop - half, 2 * half, step, 0.0).unwrap_or(0);
            }
            out.push((at, held));
        }
    }
    out
}

/// Finds the cheapest path of skips by dynamic programming over how far each frame strays from its
/// nominal place, in steps of `grid` samples.
struct Planner<'a> {
    /// Padded with `pad` silent steps at both ends.
    track: Track,
    pad: i64,
    grid: i64,
    /// Greatest stray, shortest skip and compared length, in grid steps.
    far: i64,
    least: i64,
    n: i64,
    hop: i64,
    half: i64,
    /// For the compared length from each grid step: one over its level, and how much a bad skip counts.
    level: Vec<f32>,
    weight: Vec<f32>,
    near_attack: f64,
    onsets: &'a [f64],
}

impl<'a> Planner<'a> {
    fn new(x: &[Vec<f32>], rate: u32, hop: i64, half: i64, onsets: &'a [f64]) -> Self {
        let grid = (crate::stretch::rate_scale(rate) / 2).max(1);
        let steps = |ms: f64| (ms * rate as f64 / 1000.0) as i64 / grid as i64;
        let (far, n) = (steps(STRAY_MS), 2 * half / grid as i64);
        let pad = 4 * far + 2 * n;
        let sound = brighten_by(x, grid);
        let usual = dot(&sound, &sound) / sound.len().max(1) as f32 * n as f32;
        let silence = || std::iter::repeat_n(0.0, pad as usize);
        let track = Track::new(silence().chain(sound).chain(silence()).collect());
        let near_attack = ATTACK_MS * rate as f64 / 1000.0;
        let energy = |i: usize| track.energy(i as i64, n);
        let windows = track.x.len() - n as usize;
        let level = (0..windows).map(|i| 1.0 / energy(i).sqrt().max(1e-6)).collect();
        // Skips hide best in quiet spots.
        let weight = (0..windows).map(|i| (energy(i) / usual.max(1e-12)).sqrt().clamp(0.02, 2.0)).collect();
        Self { track, pad, grid: grid as i64, far, least: steps(SHORTEST_MS).max(1), n, hop, half, level, weight, near_attack, onsets }
    }

    /// How many samples to skip before each frame of `nominal` after the first, which is at `start`.
    fn plan(&self, start: i64, nominal: &[i64]) -> Vec<i64> {
        let states = (2 * self.far + 1) as usize;
        let slot =
            |at: i64, nominal: i64| usize::try_from((at - nominal + self.grid / 2).div_euclid(self.grid) + self.far).ok().filter(|&s| s < states);
        let mut paths = vec![(f32::MAX, 0i64); states];
        paths[slot(start, nominal[0]).unwrap_or(self.far as usize)] = (0.0, start);
        let mut back: Vec<Vec<(u16, i64)>> = Vec::with_capacity(nominal.len());
        let mut match_cost = vec![0f32; states];
        for w in nominal.windows(2) {
            let mut next = vec![(f32::MAX, 0i64); states];
            let mut came = vec![(0u16, 0i64); states];
            // Every path that carries on, as its next slot, place and cost.
            let on: Vec<_> = paths
                .iter()
                .map(|&(cost, at)| {
                    let slot = (at + self.hop - w[1] + self.grid / 2).div_euclid(self.grid) + self.far;
                    (slot, at + self.hop, cost)
                })
                .collect();
            let mut offer = |j: usize, lag: i64, extra: f32| {
                let (slot, at, cost) = on[j];
                let Some(best) = next.get_mut((slot + lag) as usize) else { return };
                if cost + extra < best.0 {
                    *best = (cost + extra, at + lag * self.grid);
                    came[(slot + lag) as usize] = (j as u16, lag * self.grid);
                }
            };
            (0..states).filter(|&j| on[j].2 < f32::MAX).for_each(|j| offer(j, 0, 0.0));
            if w[1] - w[0] != self.hop {
                for lag in (-2 * self.far..=2 * self.far).filter(|l| l.abs() >= self.least) {
                    // A slot beyond this range could not be reached; one more allows for rounding.
                    let from = (-lag - 1).clamp(0, states as i64) as usize;
                    let to = (states as i64 - lag + 1).clamp(0, states as i64) as usize;
                    self.compare(w[0], lag, from..to, &mut match_cost);
                    (from..to).filter(|&j| on[j].2 < f32::MAX).for_each(|j| offer(j, lag, match_cost[j]));
                }
            }
            for (s, n) in next.iter_mut().enumerate().filter(|(_, n)| n.0 < f32::MAX) {
                n.0 += STRAY_COST * (s as f32 / self.far as f32 - 1.0).powi(2);
            }
            let best = cheapest(&paths);
            let cost = next.iter().fold(f32::MAX, |a, n| a.min(n.0));
            if cost == f32::MAX {
                next[self.far as usize] = (0.0, w[1]);
                came[self.far as usize] = (best as u16, w[1] - paths[best].1 - self.hop);
            } else {
                next.iter_mut().filter(|n| n.0 < f32::MAX).for_each(|n| n.0 -= cost);
            }
            paths = next;
            back.push(came);
        }
        let mut s = cheapest(&paths);
        let mut skips: Vec<i64> = back
            .iter()
            .rev()
            .map(|came| {
                let (from, skip) = came[s];
                s = from as usize;
                skip
            })
            .collect();
        skips.reverse();
        skips
    }

    /// The cost of skipping `lag` grid steps from each stray in `strays` around `at`.
    fn compare(&self, at: i64, lag: i64, strays: std::ops::Range<usize>, out: &mut [f32]) {
        let last = self.level.len() as i64 - 2 * self.far - 1;
        let a = ((at - self.half).div_euclid(self.grid) + self.pad - self.far).clamp(0, last);
        let b = (a + lag).clamp(0, last);
        let (a, b, n, count) = (a as usize + strays.start, b as usize + strays.start, self.n as usize, strays.len());
        let next = self.onsets.partition_point(|&o| o < at as f64 - self.near_attack);
        let struck = self.onsets.get(next).is_some_and(|&o| o < at as f64 + self.near_attack);
        let worst = 1.0 + if struck { ATTACK_COST } else { 0.0 };
        let (x, y) = (&self.track.x[a..][..n + count], &self.track.x[b..][..n + count]);
        let out = &mut out[strays];
        let mut common = dot(&x[..n], &y[..n]);
        for (j, o) in out.iter_mut().enumerate() {
            *o = common;
            common += x[j + n] * y[j + n] - x[j] * y[j];
        }
        let levels = self.level[a..][..count].iter().zip(&self.level[b..][..count]);
        let weights = self.weight[a..][..count].iter().zip(&self.weight[b..][..count]);
        for ((o, (p, q)), (v, w)) in out.iter_mut().zip(levels).zip(weights) {
            *o = SKIP_COST + v.max(*w) * (worst - (*o * p * q).clamp(0.0, 1.0));
        }
    }
}

fn cheapest(paths: &[(f32, i64)]) -> usize {
    (0..paths.len()).min_by(|&a, &b| paths[a].0.total_cmp(&paths[b].0)).unwrap_or(0)
}

/// The sum of all channels at a lower rate with its highs raised, and how many samples each covers.
fn brighten(x: &[Vec<f32>], rate: u32) -> (Vec<f32>, usize) {
    let step = (crate::stretch::rate_scale(rate) / 4).max(1);
    (brighten_by(x, step), step)
}

fn brighten_by(x: &[Vec<f32>], step: usize) -> Vec<f32> {
    let len = x.first().map_or(0, Vec::len) / step;
    let mut y: Vec<f32> = (0..len).map(|i| x.iter().map(|c| c[i * step..(i + 1) * step].iter().sum::<f32>()).sum()).collect();
    for i in (1..len).rev() {
        y[i] -= 0.95 * y[i - 1];
    }
    y
}

fn slice(x: &[f32], from: i64, n: i64) -> Option<&[f32]> {
    x.get(usize::try_from(from).ok()?..(from + n) as usize)
}

fn pulsed(x: &[f32], from: i64, n: i64, least: f32) -> bool {
    let Some(x) = slice(x, from, n) else { return false };
    let (two, four) = x.iter().fold((0f32, 0f32), |(s, t), v| (s + v * v, t + (v * v) * (v * v)));
    four * n as f32 > least * two * two
}

struct Track {
    x: Vec<f32>,
    /// Energy of everything before each sample.
    before: Vec<f64>,
}

impl Track {
    fn new(x: Vec<f32>) -> Self {
        let mut sum = 0f64;
        let before = std::iter::once(0.0).chain(x.iter().map(|v| {
            sum += (v * v) as f64;
            sum
        }));
        Self { before: before.collect(), x }
    }

    fn energy(&self, from: i64, n: i64) -> f32 {
        (self.before[(from + n) as usize] - self.before[from as usize]) as f32
    }

    /// The shift within `reach` that makes the `n` samples at `b` most like those at `a`.
    fn closest(&self, a: i64, b: i64, n: i64, reach: i64, least: f32) -> Option<i64> {
        let goal = slice(&self.x, a, n)?;
        slice(&self.x, b - reach, n + 2 * reach)?;
        let power = self.energy(a, n);
        let mut top = (least, None);
        for d in -reach..=reach {
            let y = slice(&self.x, b + d, n)?;
            let likeness = dot(goal, y) / (power * self.energy(b + d, n)).sqrt().max(1e-12) * (1.0 - 0.05 * d.abs() as f32 / reach as f32);
            if likeness > top.0 {
                top = (likeness, Some(d));
            }
        }
        top.1
    }
}

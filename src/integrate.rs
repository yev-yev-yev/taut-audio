use crate::band::Spectra;
use crate::queue::BucketQueue;
use crate::vmath::wrap;

/// How much rotation a held frame carries on, so it never drifts far from the source waveform.
const HELD_DRIFT: f32 = 0.3;

/// Rotations for one frame, relative to the start of a chunk.
///
/// The order in which bins are solved depends only on energy, so a chunk can be solved before
/// its starting rotations are known: each bin's true rotation is `theta + start[root]`.
#[derive(Clone)]
pub struct Rotation {
    pub theta: Vec<f32>,
    pub root: Vec<u32>,
}

impl Rotation {
    pub fn new(bins: usize) -> Self {
        Self { theta: vec![0.0; bins], root: vec![0; bins] }
    }

    pub fn resolve(&mut self, start: &[f32]) {
        for (t, &r) in self.theta.iter_mut().zip(&self.root) {
            *t = wrap(*t + start[r as usize]);
        }
    }
}

/// Phase-gradient heap integration for one band: every bin takes its rotation from the strongest
/// already-solved neighbour, either itself one frame ago or an adjacent bin now.
pub struct Integrator {
    done: Vec<bool>,
    queue: BucketQueue,
    /// For bins shared with the next lower band, the matching bin there.
    shared: Vec<u32>,
}

impl Integrator {
    pub fn new(bins: usize, shared: Vec<u32>) -> Self {
        Self { done: vec![false; bins], queue: BucketQueue::new(2 * bins), shared }
    }

    /// The first `shared` bins follow `lower`; `fixed` is the root whose starting rotation is always zero.
    pub fn step(&mut self, prev: &Rotation, before: &[f32], s: &Spectra, lower: Option<(&Rotation, usize)>, fixed: u32, out: &mut Rotation) {
        let nb = before.len();
        let (theta, root) = (&mut out.theta[..nb], &mut out.root[..nb]);
        let (energy, slope) = (&s.energy[..nb], &s.slope[..nb]);
        let peak = energy.iter().chain(before).fold(0f32, |a, &b| a.max(b));
        let floor = peak * 1e-11 + 1e-20;
        for ((o, t), a) in theta.iter_mut().zip(&prev.theta).zip(&s.advance) {
            *o = wrap(t + a);
        }
        root.copy_from_slice(&prev.root);
        if s.held {
            for (t, r) in theta.iter_mut().zip(root.iter_mut()) {
                *t = if *r == fixed { *t * HELD_DRIFT } else { 0.0 };
                *r = fixed;
            }
            return;
        }
        self.queue.reset(peak);
        let mut left = 0;
        let shared = lower.map_or(0, |l| l.1.min(self.shared.len()));
        for k in 0..nb {
            self.done[k] = energy[k] <= floor;
            left += !self.done[k] as usize;
            if k >= shared && before[k] > floor {
                self.queue.push(before[k], k);
            }
        }
        if let Some((lower, _)) = lower {
            for (k, &i) in self.shared[..shared].iter().enumerate() {
                theta[k] = lower.theta[i as usize];
                root[k] = lower.root[i as usize];
                if energy[k] > floor {
                    self.queue.push(energy[k], k);
                }
            }
        }
        for (k, _) in s.fresh.iter().enumerate().filter(|(_, f)| **f) {
            theta[k] = 0.0;
            root[k] = fixed;
            left -= !self.done[k] as usize;
            self.done[k] = true;
            self.queue.push(energy[k], nb + k);
        }
        if self.queue.is_empty() {
            theta.fill(0.0);
            root.fill(fixed);
            return;
        }
        while left > 0 {
            let Some(id) = self.queue.pop() else { break };
            if id < nb {
                if !self.done[id] {
                    self.done[id] = true;
                    left -= 1;
                    if (id > 0 && !self.done[id - 1]) || (id + 1 < nb && !self.done[id + 1]) {
                        self.queue.push(energy[id], nb + id);
                    }
                }
                continue;
            }
            let k = id - nb;
            if k + 1 < nb && !self.done[k + 1] {
                theta[k + 1] = wrap(theta[k] + slope[k]);
                root[k + 1] = root[k];
                self.done[k + 1] = true;
                left -= 1;
                if k + 2 < nb && !self.done[k + 2] {
                    self.queue.push(energy[k + 1], nb + k + 1);
                }
            }
            if k > 0 && !self.done[k - 1] {
                theta[k - 1] = wrap(theta[k] - slope[k - 1]);
                root[k - 1] = root[k];
                self.done[k - 1] = true;
                left -= 1;
                if k > 1 && !self.done[k - 2] {
                    self.queue.push(energy[k - 1], nb + k - 1);
                }
            }
        }
    }

    /// Makes the band below follow this one, solved as `upper`, from this one's bin `from` upwards.
    pub fn lend(&self, upper: &Rotation, from: usize, s: &Spectra, lower: &mut Rotation) {
        let bins = lower.theta.len();
        for (k, &i) in self.shared.iter().enumerate().skip(from) {
            lower.theta[i as usize] = upper.theta[k];
            lower.root[i as usize] = upper.root[k];
        }
        for w in self.shared[from.min(self.shared.len())..].windows(2) {
            let (a, b) = (w[0] as usize, w[1] as usize);
            for i in a + 1..b.min(bins) {
                let (theta, root) = if s.energy[a] > s.energy[b] {
                    (lower.theta[i - 1] + s.slope[i - 1], lower.root[a])
                } else {
                    (lower.theta[b] - s.slope[i..b].iter().sum::<f32>(), lower.root[b])
                };
                lower.theta[i] = wrap(theta);
                lower.root[i] = root;
            }
        }
    }
}

use crate::band::{BandPlan, Frame, REACH, Scratch, Spectra, handover};
use crate::cycle::{align, follow};
use crate::integrate::{Integrator, Rotation};
use crate::timemap::TimeMap;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

const CHUNK: usize = 32;
const LOCK_PRE_MS: f64 = 25.0;
const LOCK_POST_MS: f64 = 40.0;
const LOCK_SHARE: f64 = 0.5;
const LOCK_SETTLE_MS: f64 = 150.0;

#[derive(Clone, Debug)]
pub struct Config {
    pub hop: usize,
    /// Window lengths below and above the crossover.
    pub windows: [usize; 2],
    /// Crossover in Hz around attacks, and everywhere else.
    pub split: [f32; 2],
    /// Line frames up with the pitch cycle wherever the sound is a train of pulses.
    pub voice: bool,
    pub threads: usize,
}

/// Power-of-two factor that keeps window durations constant; 16 at 44.1 and 48 kHz.
pub(crate) fn rate_scale(rate: u32) -> usize {
    ((rate as f32 / 48000.0).log2().round().exp2() * 16.0).max(2.0) as usize
}

impl Config {
    /// Keeps window durations constant across sample rates.
    pub fn for_rate(rate: u32) -> Self {
        let scale = rate_scale(rate);
        Self {
            hop: 16 * scale,
            windows: [256 * scale, 64 * scale],
            split: [300.0, 2000.0],
            voice: false,
            threads: std::thread::available_parallelism().map_or(1, |n| n.get()),
        }
    }

    /// For solo speech and singing: shorter windows, and pulses kept sharp.
    pub fn for_voice(rate: u32) -> Self {
        let base = Self::for_rate(rate);
        Self { windows: [base.windows[0] / 2, base.windows[1]], split: [300.0, 600.0], voice: true, ..base }
    }
}

/// The analysis and rotations of one chunk, indexed by band and then frame.
struct Chunk {
    spectra: Vec<Vec<Spectra>>,
    rotations: Vec<Vec<Rotation>>,
    /// How far each frame's crossover is from its place around attacks to its usual one.
    calm: Vec<Vec<f32>>,
}

type Part = Vec<Vec<f32>>;

/// First-pass results waiting for their neighbours, so the second pass can see across chunk edges.
#[derive(Default)]
struct Board {
    waiting: BTreeMap<usize, Chunk>,
    /// Each first pass, with how many second passes still need it.
    parts: BTreeMap<usize, (Arc<Part>, usize)>,
    idle: Vec<Chunk>,
}

impl Board {
    fn add(&mut self, c: usize, chunks: usize, chunk: Chunk, part: Part) {
        let readers = 1 + (c > 0) as usize + (c + 1 < chunks) as usize;
        self.waiting.insert(c, chunk);
        self.parts.insert(c, (Arc::new(part), readers));
    }

    fn take(&mut self, c: usize) -> Arc<Part> {
        let (part, readers) = self.parts.get_mut(&c).unwrap();
        *readers -= 1;
        if *readers == 0 { self.parts.remove(&c).unwrap().0 } else { part.clone() }
    }

    /// Chunks among `c` and its neighbours whose surroundings are now complete.
    fn ready(&mut self, c: usize, chunks: usize) -> Vec<Ready> {
        let mut out = Vec::new();
        for j in c.saturating_sub(1)..(c + 2).min(chunks) {
            let near = [j.checked_sub(1), Some(j), Some(j + 1).filter(|&n| n < chunks)];
            if near.iter().flatten().all(|n| self.parts.contains_key(n))
                && let Some(chunk) = self.waiting.remove(&j)
            {
                out.push(Ready { index: j, chunk, near: near.map(|n| n.map(|n| self.take(n))) });
            }
        }
        out
    }
}

struct Ready {
    index: usize,
    chunk: Chunk,
    near: [Option<Arc<Part>>; 3],
}

/// Stretches `x` along `map`, producing `out_len` samples per channel.
///
/// Audio around each of `onsets` (sorted source positions) plays at its original speed, with the
/// surroundings stretched to compensate. Channels are rotated together, so phase relationships
/// between them survive for any channel count.
pub fn stretch(x: &[Vec<f32>], rate: u32, map: &TimeMap, onsets: &[f64], out_len: usize, cfg: &Config) -> Vec<Vec<f32>> {
    let (hop, nch) = (cfg.hop, x.len());
    if nch == 0 || out_len == 0 {
        return vec![Vec::new(); nch];
    }
    let ms = rate as f64 / 1000.0;
    let lead = LOCK_PRE_MS * ms;
    let map = &map.with_locks(onsets, lead, LOCK_POST_MS * ms, LOCK_SHARE, LOCK_SETTLE_MS * ms);
    let plans = [true, false].map(|low| BandPlan::new(cfg.windows[!low as usize], low, cfg.split, hop, rate));
    let widest = plans.iter().map(|p| p.n).max().unwrap_or(0);
    let pad = (widest / 2).next_multiple_of(hop);
    let total = (out_len + 2 * pad) / hop + 1;
    let chunks = total.div_ceil(CHUNK);

    let offsets: Vec<usize> = plans.iter().scan(0, |at, p| Some(std::mem::replace(at, *at + p.bins()))).collect();
    let roots: usize = plans.iter().map(BandPlan::bins).sum();
    let fixed = roots as u32;
    let identity: Vec<Rotation> = plans
        .iter()
        .zip(&offsets)
        .map(|(p, &o)| Rotation { theta: vec![0.0; p.bins()], root: (o as u32..(o + p.bins()) as u32).collect() })
        .collect();

    let nominal = |i: usize| map.inverse((i * hop) as f64 - pad as f64).round() as i64;
    let places = (0..total).map(nominal);
    let sources = if cfg.voice { follow(x, rate, hop, onsets, &places.collect::<Vec<_>>()) } else { align(x, rate, hop, onsets, places) };
    let source_at = |i: usize| sources.get(i).map_or_else(|| nominal(i), |s| s.0);
    // Moving the crossover leaves a trace near -43 dB, so it stays put where nothing is stretched.
    let reach = widest as f64;
    let stretched = |t: &f64| (map.forward(t + reach) - map.forward(t - reach) - 2.0 * reach).abs() > 1.0;
    let attacks: Vec<f64> = onsets.iter().copied().filter(stretched).collect();
    // 0 while a long window can reach an attack, rising to 1 half as far again.
    let calm = |i: usize| {
        let ta = source_at(i) as f64;
        let next = attacks.partition_point(|&t| t < ta);
        let gap = attacks[next.saturating_sub(1)..(next + 1).min(attacks.len())].iter().map(|t| (t - ta).abs()).fold(f64::MAX, f64::min);
        (gap / (widest / 4) as f64 - 2.0).clamp(0.0, 1.0) as f32
    };
    let spread = handover(&plans[0], &plans[1], hop);
    let always_shared = plans[1].lower_share();
    let frame = |i: usize| {
        let ta = source_at(i);
        let prev = (i > 0).then(|| source_at(i - 1));
        let next = prev.map_or(0, |p| onsets.partition_point(|&t| t - lead <= p as f64));
        let onset = onsets.get(next).filter(|t| **t - lead <= ta as f64).map(|&t| t as i64);
        // A frame moved to match the pitch cycle warps around its own centre.
        let ts = if ta == nominal(i) { (i * hop) as f64 - pad as f64 } else { map.forward(ta as f64) };
        Frame { ts, ta, prev, onset, held: sources[i].1 }
    };

    let next_chunk = AtomicUsize::new(0);
    // Rotations at the start of the chunk whose turn it is.
    let relay = Mutex::new((0usize, vec![0f32; roots + 1]));
    let turn = Condvar::new();
    let out = Mutex::new(vec![vec![0f32; (total - 1) * hop + 2 * pad + widest]; nch]);

    let board = Mutex::new(Board::default());
    let new_chunk = || Chunk {
        spectra: plans.iter().map(|p| (0..CHUNK).map(|_| Spectra::new(p.bins(), nch)).collect()).collect(),
        rotations: plans.iter().map(|p| vec![Rotation::new(p.bins()); CHUNK]).collect(),
        calm: vec![vec![0.0; CHUNK]; plans.len()],
    };
    let new_part = || vec![vec![0f32; CHUNK * hop + widest]; nch];
    let frames_in = |c: usize| CHUNK.min(total - c * CHUNK);

    let worker = || {
        let mut scratch: Vec<_> = plans.iter().map(|p| p.scratch(nch)).collect();
        let mut before: Vec<Vec<f32>> = plans.iter().map(|p| vec![0.0; p.bins()]).collect();
        let mut integrators: Vec<Integrator> = (0..plans.len()).map(|i| Integrator::new(plans[i].bins(), shared_bins(&plans, i))).collect();
        let mut draft = new_part();
        let mut part = new_part();
        loop {
            let c = next_chunk.fetch_add(1, Ordering::Relaxed);
            if c >= chunks {
                break;
            }
            let idle = board.lock().unwrap().idle.pop();
            let mut chunk = idle.unwrap_or_else(new_chunk);
            let Chunk { spectra, rotations, calm: eased } = &mut chunk;
            let count = frames_in(c);
            let frames: Vec<Frame> = (c * CHUNK..c * CHUNK + count).map(frame).collect();
            for b in 0..plans.len() {
                plans[b].analyse(x, &frames, hop, map, &mut spectra[b][..count], &mut before[b], &mut scratch[b]);
            }
            // In a mix only the highs keep the source waveform: there the ear follows pulses more than
            // pitch, and partials lie too close together to track.
            if !cfg.voice {
                spectra[0].iter_mut().for_each(|s| s.held = false);
            }
            let (long, short) = spectra.split_at_mut(1);
            for (l, s) in long[0][..count].iter().zip(&mut short[0][..count]) {
                plans[1].spare_partials(&plans[0], l, s);
            }
            // Around the start of the output the earliest frame stands in for those before it.
            let ease: Vec<f32> = (0..count + 2 * REACH).map(|n| calm((c * CHUNK + n).saturating_sub(REACH))).collect();
            for n in 0..count {
                eased[0][n] = ease[n + REACH];
                eased[1][n] = ease[n..].iter().zip(&spread).map(|(c, w)| c * w).sum();
                let follow = eased[0][n] > 0.1;
                for b in 0..plans.len() {
                    let (lower, this) = rotations.split_at_mut(b);
                    let (past, now) = this[0].split_at_mut(n);
                    let (prev, energy) = if n == 0 { (&identity[b], &before[b]) } else { (&past[n - 1], &spectra[b][n - 1].energy) };
                    integrators[b].step(
                        prev,
                        energy,
                        &spectra[b][n],
                        lower.last().map(|l| (&l[n], if follow { usize::MAX } else { always_shared })),
                        fixed,
                        &mut now[0],
                    );
                }
                if !follow {
                    let (lower, upper) = rotations.split_at_mut(1);
                    integrators[1].lend(&upper[0][n], always_shared, &spectra[0][n], &mut lower[0][n]);
                }
            }

            let mut held = relay.lock().unwrap();
            while held.0 != c {
                held = turn.wait(held).unwrap();
            }
            let start = held.1.clone();
            for (r, &o) in rotations.iter_mut().zip(&offsets) {
                let last = &mut r[count - 1];
                last.resolve(&start);
                held.1[o..o + last.theta.len()].copy_from_slice(&last.theta);
            }
            held.0 += 1;
            drop(held);
            turn.notify_all();
            for r in rotations.iter_mut() {
                r[..count - 1].iter_mut().for_each(|r| r.resolve(&start));
            }

            let mut first_pass = new_part();
            render(&plans, &chunk, count, hop, widest, &mut first_pass, &mut scratch);
            let ready = {
                let mut board = board.lock().unwrap();
                board.add(c, chunks, chunk, first_pass);
                board.ready(c, chunks)
            };
            for Ready { index: j, mut chunk, near } in ready {
                join(&near, CHUNK * hop, &mut draft);
                for (b, p) in plans.iter().enumerate() {
                    for n in 0..frames_in(j) {
                        let at = (n * hop + widest / 2) as i64;
                        p.refine(&draft, at, &chunk.spectra[b][n], &mut chunk.rotations[b][n].theta, &mut scratch[b]);
                    }
                }
                part.iter_mut().for_each(|p| p.fill(0.0));
                render(&plans, &chunk, frames_in(j), hop, widest, &mut part, &mut scratch);
                board.lock().unwrap().idle.push(chunk);
                let at = j * CHUNK * hop + pad - widest / 2;
                for (o, p) in out.lock().unwrap().iter_mut().zip(&part) {
                    crate::vmath::add(p, &mut o[at..]);
                }
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 0..cfg.threads.clamp(1, chunks) {
            s.spawn(worker);
        }
    });

    let mut out = out.into_inner().unwrap();
    for o in &mut out {
        o.drain(..2 * pad);
        o.truncate(out_len);
    }
    out
}

fn render(plans: &[BandPlan], chunk: &Chunk, count: usize, hop: usize, widest: usize, out: &mut Part, scratch: &mut [Scratch]) {
    for (b, p) in plans.iter().enumerate() {
        for n in 0..count {
            let at = n * hop + (widest - p.n) / 2;
            p.synthesise(&chunk.spectra[b][n], &chunk.rotations[b][n].theta, chunk.calm[b][n], at, out, &mut scratch[b]);
        }
    }
}

/// Overlap-adds a chunk's first pass with the edges of its neighbours, which start `step` apart.
fn join(near: &[Option<Arc<Part>>; 3], step: usize, out: &mut Part) {
    let [left, this, right] = near;
    for (c, o) in out.iter_mut().enumerate() {
        o.copy_from_slice(&this.as_ref().unwrap()[c]);
        if let Some(l) = left {
            crate::vmath::add(&l[c][step..], o);
        }
        if let Some(r) = right {
            crate::vmath::add(&r[c], &mut o[step..]);
        }
    }
}

fn shared_bins(plans: &[BandPlan], i: usize) -> Vec<u32> {
    let Some(low) = i.checked_sub(1).map(|i| &plans[i]) else { return Vec::new() };
    let p = &plans[i];
    let ratio = low.n / p.n;
    (p.k0..p.k0 + p.bins()).map_while(|k| (k * ratio).checked_sub(low.k0).filter(|&q| q < low.bins())).map(|q| q as u32).collect()
}

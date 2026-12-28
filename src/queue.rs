const WORDS: usize = 8;
const LEVELS: usize = WORDS * 64;
const NONE: u32 = u32::MAX;
/// Leaves two mantissa bits, so levels are at most 1 dB apart.
const SHIFT: u32 = 21;

/// Constant-time max-queue over energies, exact to within 1 dB.
/// Each id may be queued once per `reset`.
pub struct BucketQueue {
    top: u32,
    used: [u64; WORDS],
    head: [u32; LEVELS],
    next: Vec<u32>,
}

impl BucketQueue {
    pub fn new(ids: usize) -> Self {
        Self { top: 0, used: [0; WORDS], head: [NONE; LEVELS], next: vec![NONE; ids] }
    }

    /// Empties the queue and sets the largest energy it will hold.
    pub fn reset(&mut self, peak: f32) {
        self.top = peak.to_bits() >> SHIFT;
        self.used = [0; WORDS];
        self.head = [NONE; LEVELS];
    }

    pub fn is_empty(&self) -> bool {
        self.used.iter().all(|&w| w == 0)
    }

    #[inline(always)]
    pub fn push(&mut self, energy: f32, id: usize) {
        let level = (self.top.saturating_sub(energy.to_bits() >> SHIFT) as usize).min(LEVELS - 1);
        self.next[id] = self.head[level];
        self.head[level] = id as u32;
        self.used[level / 64] |= 1 << (level % 64);
    }

    #[inline(always)]
    pub fn pop(&mut self) -> Option<usize> {
        let w = self.used.iter().position(|&w| w != 0)?;
        let level = w * 64 + self.used[w].trailing_zeros() as usize;
        let id = self.head[level];
        self.head[level] = self.next[id as usize];
        if self.head[level] == NONE {
            self.used[w] &= self.used[w] - 1;
        }
        Some(id as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pops_in_descending_order() {
        let e: Vec<f32> = (0..500).map(|i| ((i * 7919) % 1000) as f32 + 0.5).collect();
        let mut q = BucketQueue::new(e.len());
        q.reset(1000.0);
        e.iter().enumerate().for_each(|(i, &v)| q.push(v, i));
        let got: Vec<f32> = std::iter::from_fn(|| q.pop()).map(|i| e[i]).collect();
        assert_eq!(got.len(), e.len());
        assert!(got.windows(2).all(|w| w[1] <= w[0] * 1.26));
        assert!(q.is_empty());
    }
}

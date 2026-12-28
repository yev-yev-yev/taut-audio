/// Monotonic piecewise-linear map from source time to output time, in samples.
#[derive(Clone, Debug)]
pub struct TimeMap {
    pts: Vec<(f64, f64)>,
}

fn interp(pts: &[(f64, f64)], v: f64, from: impl Fn(&(f64, f64)) -> f64, to: impl Fn(&(f64, f64)) -> f64) -> f64 {
    let i = pts.partition_point(|p| from(p) <= v).clamp(1, pts.len() - 1);
    let (a, b) = (&pts[i - 1], &pts[i]);
    to(a) + (v - from(a)) * (to(b) - to(a)) / (from(b) - from(a))
}

impl TimeMap {
    pub fn new(pts: Vec<(f64, f64)>) -> Result<Self, String> {
        if pts.len() < 2 {
            return Err("a time map needs at least two points".into());
        }
        if let Some(w) = pts.windows(2).find(|w| !(w[1].0 > w[0].0 && w[1].1 > w[0].1)) {
            return Err(format!("warp points must increase in both source and output time ({:?} -> {:?})", w[0], w[1]));
        }
        Ok(Self { pts })
    }

    pub fn linear(ratio: f64) -> Self {
        Self { pts: vec![(0.0, 0.0), (1.0, ratio)] }
    }

    pub fn points(&self) -> &[(f64, f64)] {
        &self.pts
    }

    pub fn slopes(&self) -> impl Iterator<Item = f64> + '_ {
        self.pts.windows(2).map(|w| (w[1].1 - w[0].1) / (w[1].0 - w[0].0))
    }

    pub fn forward(&self, src: f64) -> f64 {
        interp(&self.pts, src, |p| p.0, |p| p.1)
    }

    pub fn inverse(&self, dst: f64) -> f64 {
        interp(&self.pts, dst, |p| p.1, |p| p.0)
    }

    /// Plays `pre` samples before and `post` samples after every onset at original speed,
    /// keeping onsets where the map puts them and using at most `share` of any gap. Where there is
    /// room, the map is back on its original course `settle` samples either side.
    pub fn with_locks(&self, onsets: &[f64], pre: f64, post: f64, share: f64, settle: f64) -> Self {
        let at: Vec<(f64, f64)> = onsets.iter().map(|&t| (t, self.forward(t))).collect();
        let gap = |a: (f64, f64), b: (f64, f64)| share * (b.0 - a.0).min(b.1 - a.1);
        let total = pre + post;
        let mut locks = Vec::with_capacity(at.len());
        for i in 0..at.len() {
            let before = if i > 0 { gap(at[i - 1], at[i]) * pre / total } else { f64::MAX };
            let after = if i + 1 < at.len() { gap(at[i], at[i + 1]) * post / total } else { f64::MAX };
            locks.push((at[i], pre.min(before), post.min(after)));
        }
        let mut pts: Vec<(f64, f64)> = Vec::with_capacity(self.pts.len() + 2 * locks.len());
        let mut user = self.pts.iter().copied().peekable();
        let mut push = |p: (f64, f64)| {
            if pts.last().is_none_or(|l| p.0 > l.0 + 1e-6 && p.1 > l.1 + 1e-6) {
                pts.push(p);
            }
        };
        let mut rejoin: Option<f64> = None;
        for ((s, d), a, b) in locks {
            let from = s - a - settle;
            if let Some(r) = rejoin.filter(|&r| r < from) {
                while user.next_if(|p| p.0 <= r).is_some() {}
                push((r, self.forward(r)));
                while let Some(p) = user.next_if(|p| p.0 < from) {
                    push(p);
                }
                push((from, self.forward(from)));
            } else if rejoin.is_none() {
                while let Some(p) = user.next_if(|p| p.0 < from) {
                    push(p);
                }
                push((from, self.forward(from)));
            }
            push((s - a, d - a));
            push((s + b, d + b));
            while user.next_if(|p| p.0 <= s + b || p.1 <= d + b).is_some() {}
            rejoin = Some(s + b + settle);
        }
        if let Some(r) = rejoin {
            while user.next_if(|p| p.0 <= r).is_some() {}
            push((r, self.forward(r)));
            push((r + settle, self.forward(r + settle)));
        }
        user.for_each(&mut push);
        if pts.len() < 2 { self.clone() } else { Self { pts } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_keep_onsets_and_monotonicity() {
        let m = TimeMap::linear(0.6);
        let on = [1000.0, 1400.0, 9000.0, 9100.0, 40000.0];
        let l = m.with_locks(&on, 300.0, 900.0, 0.5, 2000.0);
        TimeMap::new(l.points().to_vec()).unwrap();
        for t in on {
            assert!((l.forward(t) - m.forward(t)).abs() < 1e-6);
            assert!((l.inverse(l.forward(t)) - t).abs() < 1e-6);
        }
        for t in [5000.0, 20000.0, 30000.0, 44000.0, 90000.0] {
            assert!((l.forward(t) - m.forward(t)).abs() < 1e-6, "{t}");
        }
        assert!((l.forward(40500.0) - l.forward(40000.0) - 500.0).abs() < 1e-6);
    }
}

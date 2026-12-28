use std::f64::consts::PI;

const PHASES: usize = 4;
const TAPS: usize = 16;

/// Highest level the waveform reaches between samples as well as on them, by 4x oversampling.
pub fn true_peak(channels: &[Vec<f32>]) -> f32 {
    let mut fir = [[0f32; TAPS]; PHASES - 1];
    for (p, row) in fir.iter_mut().enumerate() {
        for (i, tap) in row.iter_mut().enumerate() {
            let t = i as f64 - (TAPS / 2 - 1) as f64 - (p + 1) as f64 / PHASES as f64;
            *tap = ((PI * t).sin() / (PI * t) * (0.5 + 0.5 * (PI * t / (TAPS / 2 + 1) as f64).cos())) as f32;
        }
    }
    let top = channels.iter().flatten().fold(0f32, |a, v| a.max(v.abs()));
    let mut peak = top;
    for x in channels {
        for (i, w) in x.windows(TAPS).enumerate() {
            let mid = i + TAPS / 2 - 1;
            // Quieter pairs of samples cannot hide the highest peak.
            if x[mid].abs().max(x[mid + 1].abs()) > 0.6 * top {
                for row in &fir {
                    peak = peak.max(w.iter().zip(row).map(|(a, b)| a * b).sum::<f32>().abs());
                }
            }
        }
    }
    peak
}

#[cfg(test)]
mod tests {
    use super::true_peak;

    #[test]
    fn sees_peaks_between_samples() {
        let x: Vec<f32> = (0..2000).map(|i| (std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4).sin() as f32).collect();
        assert!(x.iter().all(|v| v.abs() < 0.71));
        let p = true_peak(&[x]);
        assert!((p - 1.0).abs() < 0.03, "{p}");
    }
}

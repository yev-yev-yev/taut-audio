use std::f32::consts::{FRAC_PI_2, PI, TAU};

#[inline(always)]
pub fn atan2(y: f32, x: f32) -> f32 {
    let (ax, ay) = (x.abs(), y.abs());
    let (hi, lo) = if ax > ay { (ax, ay) } else { (ay, ax) };
    let a = lo / (hi + f32::MIN_POSITIVE);
    let s = a * a;
    let p = -0.016_165_737 + s * 0.002_866_225_7;
    let p = 0.042_909_614 + s * p;
    let p = -0.075_289_64 + s * p;
    let p = 0.106_562_64 + s * p;
    let p = -0.142_089 + s * p;
    let p = 0.199_935_51 + s * p;
    let p = -0.333_331_45 + s * p;
    let r = a + a * s * p;
    let r = if ay > ax { FRAC_PI_2 - r } else { r };
    let r = if x < 0.0 { PI - r } else { r };
    if y < 0.0 { -r } else { r }
}

#[inline(always)]
pub fn sin_cos(x: f32) -> (f32, f32) {
    let i = round(x * (1.0 / FRAC_PI_2));
    let r = x - i as f32 * FRAC_PI_2;
    let z = r * r;
    let s = r + r * z * (-0.166_666_55 + z * (0.008_332_161 - z * 0.000_195_152_96));
    let c = 1.0 - 0.5 * z + z * z * (0.041_666_646 + z * (-0.001_388_731_6 + z * 0.000_024_433_157));
    let (a, b) = if i & 1 == 0 { (s, c) } else { (c, s) };
    let a = if i & 2 == 0 { a } else { -a };
    let b = if (i + 1) & 2 == 0 { b } else { -b };
    (a, b)
}

#[inline(always)]
pub fn wrap(x: f32) -> f32 {
    x - TAU * round(x * (1.0 / TAU)) as f32
}

// `f32::round` is a libm call on baseline x86-64; this vectorises everywhere.
#[inline(always)]
fn round(x: f32) -> i32 {
    (x + 0.5f32.copysign(x)) as i32
}

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s = [0f32; 16];
    let (x, y) = (a.chunks_exact(16), b.chunks_exact(16));
    let rest: f32 = x.remainder().iter().zip(y.remainder()).map(|(a, b)| a * b).sum();
    for (a, b) in x.zip(y) {
        for i in 0..16 {
            s[i] += a[i] * b[i];
        }
    }
    rest + s.iter().sum::<f32>()
}

/// Defines functions that use AVX2 on x86-64 machines that have it.
macro_rules! simd {
    ($($(#[$m:meta])* pub fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $body:block)*) => {$(
        $(#[$m])*
        pub fn $name($($arg: $ty),*) {
            #[inline(always)]
            fn imp($($arg: $ty),*) $body
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                fn avx2($($arg: $ty),*) { imp($($arg),*) }
                if is_x86_feature_detected!("avx2") {
                    // SAFETY: the feature was just detected.
                    return unsafe { avx2($($arg),*) };
                }
            }
            imp($($arg),*)
        }
    )*};
}

simd! {
pub fn atan2_slice(y: &[f32], x: &[f32], out: &mut [f32]) {
    for ((o, y), x) in out.iter_mut().zip(y).zip(x) {
        *o = atan2(*y, *x);
    }
}

pub fn sin_cos_slice(x: &[f32], s: &mut [f32], c: &mut [f32]) {
    for ((x, s), c) in x.iter().zip(s).zip(c) {
        (*s, *c) = sin_cos(*x);
    }
}

/// `c += a * conj(b)`
pub fn add_cross(a: (&[f32], &[f32]), b: (&[f32], &[f32]), c: (&mut [f32], &mut [f32])) {
    let n = c.0.len();
    let (ar, ai, br, bi, cr, ci) = (&a.0[..n], &a.1[..n], &b.0[..n], &b.1[..n], c.0, &mut c.1[..n]);
    for k in 0..n {
        cr[k] += ar[k] * br[k] + ai[k] * bi[k];
        ci[k] += ai[k] * br[k] - ar[k] * bi[k];
    }
}

pub fn add_energy(re: &[f32], im: &[f32], e: &mut [f32]) {
    for ((e, r), i) in e.iter_mut().zip(re).zip(im) {
        *e += r * r + i * i;
    }
}

/// Adds `dir` to `c`, weighted by the strongest energy within two bins. Bins beside a strong
/// partial only show how partials interfere, so they should follow it and not their own level.
pub fn anchor(energy: &[f32], dir: (&[f32], &[f32]), c: (&mut [f32], &mut [f32])) {
    const WEIGHT: f32 = 0.05;
    let n = energy.len();
    let (dr, di, cr, ci) = (&dir.0[..n], &dir.1[..n], &mut c.0[..n], &mut c.1[..n]);
    let max = |a: f32, b: f32| if a > b { a } else { b };
    for k in 2..n.saturating_sub(2) {
        let e = &energy[k - 2..k + 3];
        let w = WEIGHT * max(max(max(e[0], e[1]), max(e[2], e[3])), e[4]);
        cr[k] += w * dr[k];
        ci[k] += w * di[k];
    }
    for k in (0..n.min(2)).chain(n.saturating_sub(2).max(2)..n) {
        let w = WEIGHT * energy[k.saturating_sub(2)..(k + 3).min(n)].iter().fold(0.0, |a, &b| max(a, b));
        cr[k] += w * dr[k];
        ci[k] += w * di[k];
    }
}

/// `out = a * b`
pub fn mul_complex(a: (&[f32], &[f32]), b: (&[f32], &[f32]), out: (&mut [f32], &mut [f32])) {
    let n = out.0.len();
    let (ar, ai, br, bi, or, oi) = (&a.0[..n], &a.1[..n], &b.0[..n], &b.1[..n], out.0, &mut out.1[..n]);
    for k in 0..n {
        or[k] = ar[k] * br[k] - ai[k] * bi[k];
        oi[k] = ar[k] * bi[k] + ai[k] * br[k];
    }
}

pub fn scale(x: &mut [f32], g: &[f32]) {
    for (x, g) in x.iter_mut().zip(g) {
        *x *= g;
    }
}

pub fn window(x: &[f32], w: &[f32], out: &mut [f32]) {
    for ((o, x), w) in out.iter_mut().zip(x).zip(w) {
        *o = x * w;
    }
}

pub fn add_windowed(x: &[f32], w: &[f32], out: &mut [f32]) {
    for ((o, x), w) in out.iter_mut().zip(x).zip(w) {
        *o += x * w;
    }
}

pub fn add(x: &[f32], out: &mut [f32]) {
    for (o, x) in out.iter_mut().zip(x) {
        *o += x;
    }
}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_std() {
        for i in 0..100_000 {
            let t = (i as f32 / 100_000.0 - 0.5) * 12.0;
            let (s, c) = sin_cos(t);
            assert!((s - t.sin()).abs() < 2e-6 && (c - t.cos()).abs() < 2e-6, "{t}");
            let d = wrap(atan2(s, c) - t);
            assert!(d.abs() < 3e-6, "{t} {d}");
        }
        assert_eq!(atan2(0.0, 0.0), 0.0);
    }
}

//! Real FFTs of a fixed power-of-two size with split-complex spectra of `n / 2 + 1` bins.
//! `forward` returns twice the DFT; `inverse` is unnormalised and may destroy the spectrum.

use std::cell::RefCell;
use std::f32::consts::FRAC_1_SQRT_2;
use std::f64::consts::TAU;

type Split<'a> = (&'a [f32], &'a [f32]);
type SplitMut<'a> = (&'a mut [f32], &'a mut [f32]);

thread_local! {
    static WORK: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

/// A vector of `N` floats.
trait Lanes: Copy {
    const N: usize;
    fn splat(x: f32) -> Self;
    fn add(self, b: Self) -> Self;
    fn sub(self, b: Self) -> Self;
    fn mul(self, b: Self) -> Self;
    /// `c + self * b`
    fn mul_add(self, b: Self, c: Self) -> Self;
    /// `c - self * b`
    fn mul_sub(self, b: Self, c: Self) -> Self;
    fn reverse(self) -> Self;
    /// Interleaves two vectors; `unzip` undoes it.
    fn zip(self, b: Self) -> (Self, Self);
    fn unzip(self, b: Self) -> (Self, Self);
    /// The first lane of every vector, then the second of every vector, and so on.
    #[inline(always)]
    fn columns(v: [Self; 8]) -> [Self; 8] {
        debug_assert!(Self::N == 4);
        let ((a0, a1), (b0, b1)) = (v[0].zip(v[2]), v[1].zip(v[3]));
        let ((c0, c1), (d0, d1)) = (v[4].zip(v[6]), v[5].zip(v[7]));
        let ((a, b), (c, d)) = (a0.zip(b0), a1.zip(b1));
        let ((e, f), (g, h)) = (c0.zip(d0), c1.zip(d1));
        [a, e, b, f, c, g, d, h]
    }
    /// `p` needs no alignment.
    unsafe fn load(p: *const f32) -> Self;
    unsafe fn store(self, p: *mut f32);
}

macro_rules! lanes {
    ($name:ident($reg:ty) * $n:literal, $splat:expr, $add:expr, $sub:expr, $mul:expr, $load:expr, $store:expr, $($rest:item)*) => {
        #[derive(Clone, Copy)]
        struct $name($reg);

        // SAFETY: these vectors are only used on machines that have them.
        #[allow(unused_unsafe)]
        impl Lanes for $name {
            const N: usize = $n;
            #[inline(always)]
            fn splat(x: f32) -> Self {
                Self(unsafe { $splat(x) })
            }
            #[inline(always)]
            fn add(self, b: Self) -> Self {
                Self(unsafe { $add(self.0, b.0) })
            }
            #[inline(always)]
            fn sub(self, b: Self) -> Self {
                Self(unsafe { $sub(self.0, b.0) })
            }
            #[inline(always)]
            fn mul(self, b: Self) -> Self {
                Self(unsafe { $mul(self.0, b.0) })
            }
            #[inline(always)]
            unsafe fn load(p: *const f32) -> Self {
                Self(unsafe { $load(p) })
            }
            #[inline(always)]
            unsafe fn store(self, p: *mut f32) {
                unsafe { $store(p, self.0) }
            }
            $(#[inline(always)] $rest)*
        }
    };
}

#[cfg(target_arch = "aarch64")]
use std::arch::aarch64::*;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

#[cfg(target_arch = "aarch64")]
lanes! {
    F4(float32x4_t) * 4, vdupq_n_f32, vaddq_f32, vsubq_f32, vmulq_f32, vld1q_f32, vst1q_f32,
    fn mul_add(self, b: Self, c: Self) -> Self {
        Self(unsafe { vfmaq_f32(c.0, self.0, b.0) })
    }
    fn mul_sub(self, b: Self, c: Self) -> Self {
        Self(unsafe { vfmsq_f32(c.0, self.0, b.0) })
    }
    fn reverse(self) -> Self {
        Self(unsafe { vextq_f32::<2>(vrev64q_f32(self.0), vrev64q_f32(self.0)) })
    }
    fn zip(self, b: Self) -> (Self, Self) {
        unsafe { (Self(vzip1q_f32(self.0, b.0)), Self(vzip2q_f32(self.0, b.0))) }
    }
    fn unzip(self, b: Self) -> (Self, Self) {
        unsafe { (Self(vuzp1q_f32(self.0, b.0)), Self(vuzp2q_f32(self.0, b.0))) }
    }
}

#[cfg(target_arch = "x86_64")]
lanes! {
    F4(__m128) * 4, _mm_set1_ps, _mm_add_ps, _mm_sub_ps, _mm_mul_ps, _mm_loadu_ps, _mm_storeu_ps,
    fn mul_add(self, b: Self, c: Self) -> Self {
        c.add(self.mul(b))
    }
    fn mul_sub(self, b: Self, c: Self) -> Self {
        c.sub(self.mul(b))
    }
    fn reverse(self) -> Self {
        Self(unsafe { _mm_shuffle_ps::<0x1b>(self.0, self.0) })
    }
    fn zip(self, b: Self) -> (Self, Self) {
        unsafe { (Self(_mm_unpacklo_ps(self.0, b.0)), Self(_mm_unpackhi_ps(self.0, b.0))) }
    }
    fn unzip(self, b: Self) -> (Self, Self) {
        unsafe { (Self(_mm_shuffle_ps::<0x88>(self.0, b.0)), Self(_mm_shuffle_ps::<0xdd>(self.0, b.0))) }
    }
}

#[cfg(target_arch = "x86_64")]
lanes! {
    F8(__m256) * 8, _mm256_set1_ps, _mm256_add_ps, _mm256_sub_ps, _mm256_mul_ps, _mm256_loadu_ps, _mm256_storeu_ps,
    fn mul_add(self, b: Self, c: Self) -> Self {
        Self(unsafe { _mm256_fmadd_ps(self.0, b.0, c.0) })
    }
    fn mul_sub(self, b: Self, c: Self) -> Self {
        Self(unsafe { _mm256_fnmadd_ps(self.0, b.0, c.0) })
    }
    fn reverse(self) -> Self {
        Self(unsafe { _mm256_permute_ps::<0x1b>(_mm256_permute2f128_ps::<1>(self.0, self.0)) })
    }
    fn zip(self, b: Self) -> (Self, Self) {
        unsafe {
            let (l, h) = (_mm256_unpacklo_ps(self.0, b.0), _mm256_unpackhi_ps(self.0, b.0));
            (Self(_mm256_permute2f128_ps::<0x20>(l, h)), Self(_mm256_permute2f128_ps::<0x31>(l, h)))
        }
    }
    fn unzip(self, b: Self) -> (Self, Self) {
        unsafe {
            let (l, h) = (_mm256_shuffle_ps::<0x88>(self.0, b.0), _mm256_shuffle_ps::<0xdd>(self.0, b.0));
            let (l, h) = (_mm256_permute4x64_pd::<0xd8>(_mm256_castps_pd(l)), _mm256_permute4x64_pd::<0xd8>(_mm256_castps_pd(h)));
            (Self(_mm256_castpd_ps(l)), Self(_mm256_castpd_ps(h)))
        }
    }
    fn columns(mut v: [Self; 8]) -> [Self; 8] {
        unsafe {
            for i in [0, 4] {
                let (a, b, c, d) = (v[i].0, v[i + 1].0, v[i + 2].0, v[i + 3].0);
                let (l, h) = (_mm256_unpacklo_ps(a, b), _mm256_unpacklo_ps(c, d));
                v[i] = Self(_mm256_shuffle_ps::<0x44>(l, h));
                v[i + 1] = Self(_mm256_shuffle_ps::<0xee>(l, h));
                let (l, h) = (_mm256_unpackhi_ps(a, b), _mm256_unpackhi_ps(c, d));
                v[i + 2] = Self(_mm256_shuffle_ps::<0x44>(l, h));
                v[i + 3] = Self(_mm256_shuffle_ps::<0xee>(l, h));
            }
            for i in 0..4 {
                let (a, b) = (v[i].0, v[i + 4].0);
                v[i] = Self(_mm256_permute2f128_ps::<0x20>(a, b));
                v[i + 4] = Self(_mm256_permute2f128_ps::<0x31>(a, b));
            }
        }
        v
    }
}

impl Lanes for f32 {
    const N: usize = 1;
    #[inline(always)]
    fn splat(x: f32) -> Self {
        x
    }
    #[inline(always)]
    fn add(self, b: Self) -> Self {
        self + b
    }
    #[inline(always)]
    fn sub(self, b: Self) -> Self {
        self - b
    }
    #[inline(always)]
    fn mul(self, b: Self) -> Self {
        self * b
    }
    #[inline(always)]
    fn mul_add(self, b: Self, c: Self) -> Self {
        c + self * b
    }
    #[inline(always)]
    fn mul_sub(self, b: Self, c: Self) -> Self {
        c - self * b
    }
    #[inline(always)]
    fn reverse(self) -> Self {
        self
    }
    #[inline(always)]
    fn zip(self, b: Self) -> (Self, Self) {
        (self, b)
    }
    #[inline(always)]
    fn unzip(self, b: Self) -> (Self, Self) {
        (self, b)
    }
    #[inline(always)]
    fn columns(v: [Self; 8]) -> [Self; 8] {
        v
    }
    #[inline(always)]
    unsafe fn load(p: *const f32) -> Self {
        unsafe { *p }
    }
    #[inline(always)]
    unsafe fn store(self, p: *mut f32) {
        unsafe { *p = self }
    }
}

#[inline(always)]
fn add<V: Lanes>(a: (V, V), b: (V, V)) -> (V, V) {
    (a.0.add(b.0), a.1.add(b.1))
}

#[inline(always)]
fn sub<V: Lanes>(a: (V, V), b: (V, V)) -> (V, V) {
    (a.0.sub(b.0), a.1.sub(b.1))
}

#[inline(always)]
fn mul<V: Lanes>(a: (V, V), w: (V, V)) -> (V, V) {
    (a.1.mul_sub(w.1, a.0.mul(w.0)), a.1.mul_add(w.0, a.0.mul(w.1)))
}

#[inline(always)]
fn dft4<V: Lanes>(x: [(V, V); 4]) -> [(V, V); 4] {
    let (a, b, c, d) = (add(x[0], x[2]), sub(x[0], x[2]), add(x[1], x[3]), sub(x[1], x[3]));
    [add(a, c), (b.0.add(d.1), b.1.sub(d.0)), sub(a, c), (b.0.sub(d.1), b.1.add(d.0))]
}

#[inline(always)]
fn dft<const R: usize, V: Lanes>(x: &mut [(V, V); R]) {
    if R == 2 {
        (x[0], x[1]) = (add(x[0], x[1]), sub(x[0], x[1]));
    } else if R == 4 {
        [x[0], x[1], x[2], x[3]] = dft4([x[0], x[1], x[2], x[3]]);
    } else {
        let (b0, b1, b2, b3) = (sub(x[0], x[4]), sub(x[1], x[5]), sub(x[2], x[6]), sub(x[3], x[7]));
        [x[0], x[2], x[4], x[6]] = dft4([add(x[0], x[4]), add(x[1], x[5]), add(x[2], x[6]), add(x[3], x[7])]);
        // The odd outputs, with the factor of the eighth roots left to the last additions.
        let (a, b) = ((b0.0.add(b2.1), b0.1.sub(b2.0)), (b0.0.sub(b2.1), b0.1.add(b2.0)));
        let (e, f) = ((b1.0.add(b1.1), b1.1.sub(b1.0)), (b3.1.sub(b3.0), b3.0.add(b3.1)));
        let (c, d) = ((e.0.add(f.0), e.1.sub(f.1)), (e.0.sub(f.0), e.1.add(f.1)));
        let g = V::splat(FRAC_1_SQRT_2);
        x[1] = (c.0.mul_add(g, a.0), c.1.mul_add(g, a.1));
        x[5] = (c.0.mul_sub(g, a.0), c.1.mul_sub(g, a.1));
        x[3] = (d.1.mul_add(g, b.0), d.0.mul_sub(g, b.1));
        x[7] = (d.1.mul_sub(g, b.0), d.0.mul_add(g, b.1));
    }
}

/// The first pass, from `x` (interleaved in `x.0` if `PAIRS`) to one butterfly after another in `y`.
#[inline(always)]
fn first<const R: usize, const PAIRS: bool, V: Lanes>(x: Split, y: SplitMut, tw: &[f32]) {
    let len = y.0.len();
    let m = len / R;
    assert!(len.is_multiple_of(R * V::N) && y.1.len() == len && tw.len() == 2 * (R - 1) * m && (R == 8 || V::N == 1));
    assert!(if PAIRS { x.0.len() == 2 * len } else { x.0.len() == len && x.1.len() == len });
    let (xr, xi, yr, yi, tw) = (x.0.as_ptr(), x.1.as_ptr(), y.0.as_mut_ptr(), y.1.as_mut_ptr(), tw.as_ptr());
    for p in (0..m).step_by(V::N) {
        let mut v = [(V::splat(0.0), V::splat(0.0)); R];
        // SAFETY: all indices are below the lengths checked above, as `p + V::N <= m`.
        unsafe {
            for r in 0..R {
                let i = p + r * m;
                v[r] = if PAIRS { V::load(xr.add(2 * i)).unzip(V::load(xr.add(2 * i + V::N))) } else { (V::load(xr.add(i)), V::load(xi.add(i))) };
            }
            dft(&mut v);
            for r in 1..R {
                let w = tw.add(2 * (r - 1) * m + p);
                v[r] = mul(v[r], (V::load(w), V::load(w.add(m))));
            }
            if R == 8 {
                let re = V::columns([v[0].0, v[1].0, v[2].0, v[3].0, v[4].0, v[5].0, v[6].0, v[7].0]);
                let im = V::columns([v[0].1, v[1].1, v[2].1, v[3].1, v[4].1, v[5].1, v[6].1, v[7].1]);
                for r in 0..R {
                    v[r] = (re[r], im[r]);
                }
            }
            for r in 0..R {
                v[r].0.store(yr.add(R * p + r * V::N));
                v[r].1.store(yi.add(R * p + r * V::N));
            }
        }
    }
}

/// A pass over `s` interleaved transforms.
#[inline(always)]
fn middle<const R: usize, V: Lanes>(x: Split, y: SplitMut, s: usize, tw: &[f32]) {
    let len = x.0.len();
    let q = len / R;
    assert!(s.is_multiple_of(V::N) && q.is_multiple_of(s) && len.is_multiple_of(R) && x.1.len() == len && y.0.len() == len && y.1.len() == len);
    assert!(tw.len() == 2 * (R - 1) * (q / s));
    let (xr, xi, yr, yi) = (x.0.as_ptr(), x.1.as_ptr(), y.0.as_mut_ptr(), y.1.as_mut_ptr());
    for (p, tw) in tw.chunks_exact(2 * (R - 1)).enumerate() {
        let mut w = [(V::splat(0.0), V::splat(0.0)); R];
        for r in 1..R {
            w[r] = (V::splat(tw[2 * r - 2]), V::splat(tw[2 * r - 1]));
        }
        for k in (0..s).step_by(V::N) {
            let mut v = w;
            // SAFETY: `p * s + k + V::N <= q`, so all indices are below `R * q`, the length checked above.
            unsafe {
                for r in 0..R {
                    let i = p * s + k + r * q;
                    v[r] = (V::load(xr.add(i)), V::load(xi.add(i)));
                }
                dft(&mut v);
                for r in 0..R {
                    let (c, i) = (if r == 0 { v[r] } else { mul(v[r], w[r]) }, (p * R + r) * s + k);
                    c.0.store(yr.add(i));
                    c.1.store(yi.add(i));
                }
            }
        }
    }
}

/// The last pass. If `PAIRS`, writes to `y.0` with imaginary parts before real ones.
#[inline(always)]
fn last<const R: usize, const PAIRS: bool, V: Lanes>(x: Split, y: SplitMut) {
    let len = x.0.len();
    let q = len / R;
    assert!(len.is_multiple_of(R * V::N) && x.1.len() == len);
    assert!(if PAIRS { y.0.len() == 2 * len } else { y.0.len() == len && y.1.len() == len });
    let (xr, xi, yr, yi) = (x.0.as_ptr(), x.1.as_ptr(), y.0.as_mut_ptr(), y.1.as_mut_ptr());
    for k in (0..q).step_by(V::N) {
        let mut v = [(V::splat(0.0), V::splat(0.0)); R];
        // SAFETY: `k + V::N <= q`, so all indices are below the lengths checked above.
        unsafe {
            for r in 0..R {
                v[r] = (V::load(xr.add(k + r * q)), V::load(xi.add(k + r * q)));
            }
            dft(&mut v);
            for r in 0..R {
                let i = k + r * q;
                if PAIRS {
                    let (a, b) = v[r].1.zip(v[r].0);
                    a.store(yr.add(2 * i));
                    b.store(yr.add(2 * i + V::N));
                } else {
                    v[r].0.store(yr.add(i));
                    v[r].1.store(yi.add(i));
                }
            }
        }
    }
}

/// Turns bins `k` and `h - k` of the half-size FFT into those of the real one, or back if `BACK`, for `k` from
/// `from` while whole vectors fit below `h / 2`. Returns the first `k` not done.
#[inline(always)]
fn pack<const BACK: bool, V: Lanes>(re: &mut [f32], im: &mut [f32], w: Split, from: usize) -> usize {
    let h = re.len() - 1;
    assert!(from > 0 && im.len() == h + 1 && w.0.len() == h / 2 && w.1.len() == h / 2);
    let (re, im, wr, wi) = (re.as_mut_ptr(), im.as_mut_ptr(), w.0.as_ptr(), w.1.as_ptr());
    let mut k = from;
    while k + V::N <= h / 2 {
        let j = h + 1 - k - V::N;
        // SAFETY: `k + V::N <= h / 2 < j` and `j + V::N <= h`.
        unsafe {
            let (a, w) = ((V::load(re.add(k)), V::load(im.add(k))), (V::load(wr.add(k)), V::load(wi.add(k))));
            let b = (V::load(re.add(j)).reverse(), V::load(im.add(j)).reverse());
            let (e, d) = ((a.0.add(b.0), a.1.sub(b.1)), (a.0.sub(b.0), a.1.add(b.1)));
            let (x, y) = if BACK {
                let o = (d.1.mul_add(w.1, d.0.mul(w.0)), d.0.mul_sub(w.1, d.1.mul(w.0)));
                ((e.0.sub(o.1), e.1.add(o.0)), (e.0.add(o.1), o.0.sub(e.1)))
            } else {
                let t = (d.0.mul_add(w.1, d.1.mul(w.0)), d.0.mul_sub(w.0, d.1.mul(w.1)));
                ((e.0.add(t.0), e.1.add(t.1)), (e.0.sub(t.0), t.1.sub(e.1)))
            };
            x.0.store(re.add(k));
            x.1.store(im.add(k));
            y.0.reverse().store(re.add(j));
            y.1.reverse().store(im.add(j));
        }
        k += V::N;
    }
    k
}

/// Runs a method with the widest vectors the machine has; the shortest transforms do not fill any.
macro_rules! dispatch {
    ($self:ident.$run:ident($($arg:ident: $ty:ty),*)) => {{
        #[cfg(target_arch = "x86_64")]
        {
            #[target_feature(enable = "avx2,fma")]
            fn avx2(fft: &RealFft, $($arg: $ty),*) {
                fft.$run::<F8>($($arg),*)
            }
            if $self.n >= 128 && is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
                // SAFETY: the features were just detected.
                return unsafe { avx2($self, $($arg),*) };
            }
        }
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        if $self.n >= 128 {
            return $self.$run::<F4>($($arg),*);
        }
        $self.$run::<f32>($($arg),*)
    }};
}

/// A Stockham FFT of radix 8 and 4 over `n / 2` complex points, plus the usual real packing.
pub struct RealFft {
    n: usize,
    /// Radix and twiddles of each pass: by power, part and butterfly in the first, by butterfly, power and part after.
    passes: Vec<(usize, Vec<f32>)>,
    pack: (Vec<f32>, Vec<f32>),
}

fn unit(num: usize, den: usize) -> (f32, f32) {
    let (s, c) = (-TAU * num as f64 / den as f64).sin_cos();
    (c as f32, s as f32)
}

impl RealFft {
    pub fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 16);
        let log = n.trailing_zeros() as usize - 1;
        let radices = match log % 3 {
            _ if log == 3 => vec![4, 2],
            0 => vec![8; log / 3],
            1 => [vec![8; log / 3 - 1], vec![4, 4]].concat(),
            _ => [vec![8; log / 3], vec![4]].concat(),
        };
        let mut len = n / 2;
        let mut passes = Vec::new();
        for r in radices {
            let m = len / r;
            let mut tw = vec![0.0; 2 * (r - 1) * m];
            for (p, j) in (0..m).flat_map(|p| (1..r).map(move |j| (p, j))) {
                let at = 2 * (j - 1);
                let (a, b) = if passes.is_empty() { (at * m + p, (at + 1) * m + p) } else { (2 * (r - 1) * p + at, 2 * (r - 1) * p + at + 1) };
                (tw[a], tw[b]) = unit(j * p, len);
            }
            passes.push((r, tw));
            len = m;
        }
        Self { n, passes, pack: (0..n / 4).map(|k| unit(k, n)).unzip() }
    }

    pub fn roundtrip_scale(&self) -> f32 {
        0.5 / self.n as f32
    }

    #[inline(always)]
    fn first<const PAIRS: bool, V: Lanes>(&self, x: Split, y: SplitMut) {
        match &self.passes[0] {
            (4, tw) => first::<4, PAIRS, V>(x, y, tw),
            (_, tw) => first::<8, PAIRS, V>(x, y, tw),
        }
    }

    /// All passes but the first and last, from `a` to `b` to `a` and so on. Returns the pair holding the result, then the other.
    #[inline(always)]
    fn middle<'a, V: Lanes>(&self, mut a: SplitMut<'a>, mut b: SplitMut<'a>) -> (SplitMut<'a>, SplitMut<'a>) {
        let mut s = self.passes[0].0;
        for (r, tw) in &self.passes[1..self.passes.len() - 1] {
            if *r == 8 {
                middle::<8, V>((a.0, a.1), (b.0, b.1), s, tw);
            } else {
                middle::<4, V>((a.0, a.1), (b.0, b.1), s, tw);
            }
            s *= r;
            std::mem::swap(&mut a, &mut b);
        }
        (a, b)
    }

    #[inline(always)]
    fn last<const PAIRS: bool, V: Lanes>(&self, x: Split, y: SplitMut) {
        match self.passes[self.passes.len() - 1].0 {
            2 => last::<2, PAIRS, V>(x, y),
            4 => last::<4, PAIRS, V>(x, y),
            _ => last::<8, PAIRS, V>(x, y),
        }
    }

    #[inline(always)]
    fn pack<const BACK: bool, V: Lanes>(&self, re: &mut [f32], im: &mut [f32]) {
        let (w, q) = ((&self.pack.0[..], &self.pack.1[..]), self.n / 4);
        let k = pack::<BACK, V>(re, im, w, 1);
        pack::<BACK, f32>(re, im, w, k);
        (re[q], im[q]) = (2.0 * re[q], -2.0 * im[q]);
    }

    #[inline(always)]
    fn run_forward<V: Lanes>(&self, x: &[f32], re: &mut [f32], im: &mut [f32], work: &mut [f32]) {
        let h = self.n / 2;
        let (out, work) = ((&mut re[..h], &mut im[..h]), work.split_at_mut(h));
        let (a, b) = if self.passes.len() % 2 == 1 { (out, work) } else { (work, out) };
        self.first::<true, V>((x, &[]), (a.0, a.1));
        let (a, b) = self.middle::<V>(a, b);
        self.last::<false, V>((a.0, a.1), b);
        let (r0, i0) = (re[0], im[0]);
        (re[0], im[0], re[h], im[h]) = (2.0 * (r0 + i0), 0.0, 2.0 * (r0 - i0), 0.0);
        self.pack::<false, V>(re, im);
    }

    #[inline(always)]
    fn run_inverse<V: Lanes>(&self, re: &mut [f32], im: &mut [f32], x: &mut [f32], work: &mut [f32]) {
        let h = self.n / 2;
        (re[0], im[0]) = (re[0] + re[h], re[0] - re[h]);
        self.pack::<true, V>(re, im);
        // Real and imaginary parts swap places on the way in and out, which turns the FFT into its inverse.
        let (a, b) = ((&mut im[..h], &mut re[..h]), work.split_at_mut(h));
        self.first::<false, V>((a.0, a.1), (b.0, b.1));
        let (a, _) = self.middle::<V>(b, a);
        self.last::<true, V>((a.0, a.1), (x, &mut []));
    }

    pub fn forward(&self, x: &[f32], re: &mut [f32], im: &mut [f32]) {
        let h = self.n / 2;
        assert!(x.len() == self.n && re.len() == h + 1 && im.len() == h + 1);
        WORK.with_borrow_mut(|work| {
            work.resize(self.n, 0.0);
            dispatch!(self.run_forward(x: &[f32], re: &mut [f32], im: &mut [f32], work: &mut [f32]))
        });
    }

    pub fn inverse(&self, re: &mut [f32], im: &mut [f32], x: &mut [f32]) {
        let h = self.n / 2;
        assert!(x.len() == self.n && re.len() == h + 1 && im.len() == h + 1);
        WORK.with_borrow_mut(|work| {
            work.resize(self.n, 0.0);
            dispatch!(self.run_inverse(re: &mut [f32], im: &mut [f32], x: &mut [f32], work: &mut [f32]))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::RealFft;

    fn noise(n: usize) -> Vec<f32> {
        (0..n).map(|i| ((i * i * 31 + 7 * i) % 101) as f32 / 101.0 - 0.4).collect()
    }

    #[test]
    fn matches_dft_and_roundtrips() {
        for n in (4..15).map(|b| 1usize << b) {
            let x = noise(n);
            let f = RealFft::new(n);
            let (mut re, mut im) = (vec![0f32; n / 2 + 1], vec![0f32; n / 2 + 1]);
            f.forward(&x, &mut re, &mut im);
            for k in [0, 1, 2, n / 4 - 1, n / 4, n / 4 + 1, n / 2 - 1, n / 2] {
                let (mut a, mut b) = (0f64, 0f64);
                for (i, v) in x.iter().enumerate() {
                    let (s, c) = (-std::f64::consts::TAU * ((k * i) % n) as f64 / n as f64).sin_cos();
                    a += 2.0 * *v as f64 * c;
                    b += 2.0 * *v as f64 * s;
                }
                assert!((a - re[k] as f64).abs() < 2e-3 && (b - im[k] as f64).abs() < 2e-3, "n {n} k {k}");
            }
            let mut y = vec![0f32; n];
            f.inverse(&mut re, &mut im, &mut y);
            let err = x.iter().zip(&y).map(|(a, b)| (a - b * f.roundtrip_scale()).abs()).fold(0.0, f32::max);
            assert!(err < 1e-6, "n {n}: {err}");
        }
    }

    #[test]
    fn vector_widths_agree() {
        for n in (7..15).map(|b| 1usize << b) {
            let (x, f, h) = (noise(n), RealFft::new(n), n / 2 + 1);
            let (mut a, mut b, mut work) = (vec![0f32; 2 * h], vec![0f32; 2 * h], vec![0f32; n]);
            let ((ar, ai), (br, bi)) = (a.split_at_mut(h), b.split_at_mut(h));
            f.forward(&x, ar, ai);
            f.run_forward::<f32>(&x, br, bi, &mut work);
            assert!(ar.iter().zip(&*br).chain(ai.iter().zip(&*bi)).all(|(a, b)| (a - b).abs() < 2e-3), "n {n}");
            let (mut y, mut z) = (vec![0f32; n], vec![0f32; n]);
            f.inverse(ar, ai, &mut y);
            f.run_inverse::<f32>(br, bi, &mut z, &mut work);
            assert!(y.iter().zip(&z).all(|(a, b)| (a - b).abs() * f.roundtrip_scale() < 1e-6), "n {n}");
        }
    }

    #[test]
    fn alignment_does_not_matter() {
        let (n, h) = (2048, 1025);
        let (x, f) = (noise(n + 3), RealFft::new(n));
        let run = |at: usize| {
            let (mut x0, mut re, mut im, mut y) = (vec![0f32; n + 3], vec![0f32; h + 3], vec![0f32; h + 3], vec![0f32; n + 3]);
            x0[at..][..n].copy_from_slice(&x[..n]);
            f.forward(&x0[at..][..n], &mut re[at..][..h], &mut im[at..][..h]);
            let spectrum = (re[at..][..h].to_vec(), im[at..][..h].to_vec());
            f.inverse(&mut re[at..][..h], &mut im[at..][..h], &mut y[at..][..n]);
            (spectrum, y[at..][..n].to_vec())
        };
        assert!((1..4).all(|at| run(at) == run(0)));
    }
}

//! Stand-in for the `easyfft` crate, with only what `nnnoiseless` (the noise cancelling) calls: a real
//! Fourier transform and its inverse, neither normalized. The original brings rustfft, whose code for
//! every size and processor made up a quarter of open-sonar.exe. Here it is one plain mixed-radix
//! transform, planned once per size. Checked against the original: see the test.

use std::cell::RefCell;
use std::f64::consts::TAU;
use std::ops::{Add, AddAssign, Deref, Mul, MulAssign, Sub};

pub mod num_complex {
    pub type Complex32 = super::Complex<f32>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Complex<T> {
    pub re: T,
    pub im: T,
}

type C = Complex<f32>;

impl Add for C {
    type Output = C;
    #[inline(always)]
    fn add(self, o: C) -> C {
        C { re: self.re + o.re, im: self.im + o.im }
    }
}
impl Sub for C {
    type Output = C;
    #[inline(always)]
    fn sub(self, o: C) -> C {
        C { re: self.re - o.re, im: self.im - o.im }
    }
}
impl Mul for C {
    type Output = C;
    #[inline(always)]
    fn mul(self, o: C) -> C {
        C { re: self.re * o.re - self.im * o.im, im: self.re * o.im + self.im * o.re }
    }
}
impl Mul<f32> for C {
    type Output = C;
    #[inline(always)]
    fn mul(self, k: f32) -> C {
        C { re: self.re * k, im: self.im * k }
    }
}
impl Mul<&f32> for &C {
    type Output = C;
    fn mul(self, k: &f32) -> C {
        *self * *k
    }
}
impl AddAssign for C {
    fn add_assign(&mut self, o: C) {
        *self = *self + o;
    }
}
impl MulAssign<f32> for C {
    fn mul_assign(&mut self, k: f32) {
        *self = *self * k;
    }
}

fn conj(c: C) -> C {
    C { re: c.re, im: -c.im }
}

/// A transform of `n` real values through a complex one of half the size.
struct Plan {
    n: usize,
    factors: Vec<usize>,
    /// exp(-2 pi i k / (n / 2)) and exp(-2 pi i k / n).
    half: Vec<C>,
    full: Vec<C>,
    a: Vec<C>,
    b: Vec<C>,
}

impl Plan {
    fn new(n: usize) -> Plan {
        assert!(n >= 2 && n % 2 == 0, "an even number of samples");
        let (mut rest, mut factors) = (n / 2, Vec::new());
        for f in [4, 2, 3, 5].into_iter().chain((7..).step_by(2)) {
            while rest % f == 0 {
                factors.push(f);
                rest /= f;
            }
            if rest == 1 {
                break;
            }
        }
        let roots = |n: usize| (0..n).map(|k| (-TAU * k as f64 / n as f64).sin_cos()).map(|(s, c)| C { re: c as f32, im: s as f32 }).collect();
        Plan { n, factors, half: roots(n / 2), full: roots(n), a: vec![C::default(); n / 2], b: vec![C::default(); n / 2] }
    }

    /// The complex transform of `a`, in place (Stockham: no reordering at the end).
    fn run(&mut self) {
        let m = self.n / 2;
        let mut done = 1;
        for &r in &self.factors {
            let (groups, step) = (m / r, m / (done * r));
            for g in 0..groups {
                let k = g % done;
                let mut x = [C::default(); 16];
                for (j, x) in x[..r.min(16)].iter_mut().enumerate() {
                    *x = self.a[g + j * groups] * self.half[j * k * step % m];
                }
                let at = (g / done) * done * r + k;
                match r {
                    2 => (self.b[at], self.b[at + done]) = (x[0] + x[1], x[0] - x[1]),
                    4 => {
                        let (p, q, s, t) = (x[0] + x[2], x[0] - x[2], x[1] + x[3], x[1] - x[3]);
                        let t = C { re: t.im, im: -t.re }; // times -i
                        (self.b[at], self.b[at + done], self.b[at + 2 * done], self.b[at + 3 * done]) = (p + s, q + t, p - s, q - t);
                    }
                    _ => {
                        for i in 0..r {
                            let mut sum = C::default();
                            for j in 0..r {
                                let x = if r <= 16 { x[j] } else { self.a[g + j * groups] * self.half[j * k * step % m] };
                                sum += x * self.half[i * j % r * (m / r)];
                            }
                            self.b[at + i * done] = sum;
                        }
                    }
                }
            }
            std::mem::swap(&mut self.a, &mut self.b);
            done *= r;
        }
    }

    fn forward(&mut self, input: &[f32], out: &mut [C]) {
        let m = self.n / 2;
        for (a, x) in self.a.iter_mut().zip(input.chunks_exact(2)) {
            *a = C { re: x[0], im: x[1] };
        }
        self.run();
        for k in 0..=m {
            let (z, y) = (self.a[k % m], conj(self.a[(m - k) % m]));
            let (even, odd) = ((z + y) * 0.5, (z - y) * 0.5);
            let odd = C { re: odd.im, im: -odd.re }; // times -i
            out[k] = even + odd * if k == m { C { re: -1.0, im: 0.0 } } else { self.full[k] };
        }
    }

    fn inverse(&mut self, input: &[C], out: &mut [f32]) {
        let m = self.n / 2;
        for k in 0..m {
            let (x, y) = (input[k], conj(input[m - k]));
            let (even, odd) = (x + y, (x - y) * conj(self.full[k]));
            // The inverse is the forward one of the conjugate, conjugated.
            self.a[k] = conj(even + C { re: -odd.im, im: odd.re });
        }
        self.run();
        for (o, a) in out.chunks_exact_mut(2).zip(&self.a) {
            (o[0], o[1]) = (a.re, -a.im);
        }
    }
}

fn with_plan(n: usize, f: impl FnOnce(&mut Plan)) {
    thread_local!(static PLANS: RefCell<Vec<Plan>> = const { RefCell::new(Vec::new()) });
    PLANS.with_borrow_mut(|plans| {
        let i = plans.iter().position(|p| p.n == n).unwrap_or_else(|| {
            plans.push(Plan::new(n));
            plans.len() - 1
        });
        f(&mut plans[i]);
    });
}

pub mod dyn_size {
    pub mod realfft {
        use super::super::*;

        /// The transform of real values: bin 0, then the others up to half the length.
        #[derive(Clone, Debug)]
        pub struct DynRealDft<T> {
            bins: Box<[Complex<T>]>,
            len: usize,
        }

        impl DynRealDft<f32> {
            pub fn new(zeroth_bin: f32, frequency_bins: &[C], original_length: usize) -> Self {
                assert_eq!(frequency_bins.len(), original_length / 2);
                Self { bins: std::iter::once(C { re: zeroth_bin, im: 0.0 }).chain(frequency_bins.iter().copied()).collect(), len: original_length }
            }
            pub fn get_offset(&self) -> &f32 {
                &self.bins[0].re
            }
            pub fn get_offset_mut(&mut self) -> &mut f32 {
                &mut self.bins[0].re
            }
            pub fn get_frequency_bins(&self) -> &[C] {
                &self.bins[1..]
            }
            pub fn get_frequency_bins_mut(&mut self) -> &mut [C] {
                &mut self.bins[1..]
            }
            pub fn real_ifft_using(&self, output: &mut [f32]) {
                assert_eq!(output.len(), self.len);
                with_plan(self.len, |p| p.inverse(&self.bins, output));
            }
        }

        impl Deref for DynRealDft<f32> {
            type Target = [C];
            fn deref(&self) -> &[C] {
                &self.bins
            }
        }
        impl MulAssign<f32> for DynRealDft<f32> {
            fn mul_assign(&mut self, k: f32) {
                self.bins.iter_mut().for_each(|c| *c *= k);
            }
        }
        impl MulAssign<&[f32]> for DynRealDft<f32> {
            fn mul_assign(&mut self, k: &[f32]) {
                self.bins.iter_mut().zip(k).for_each(|(c, k)| *c *= *k);
            }
        }

        pub trait RealFft {
            fn real_fft_using(&self, output: &mut DynRealDft<f32>);
        }
        impl RealFft for [f32] {
            fn real_fft_using(&self, output: &mut DynRealDft<f32>) {
                assert_eq!(self.len(), output.len);
                with_plan(output.len, |p| p.forward(self, &mut output.bins));
            }
        }
    }
}

pub mod prelude {
    pub use super::dyn_size::realfft::RealFft;
}

#[cfg(test)]
mod tests {
    use super::dyn_size::realfft::DynRealDft;
    use super::prelude::*;
    use super::*;

    #[test]
    fn matches_the_definition_and_comes_back() {
        for n in [960usize, 8, 30, 14] {
            let x: Vec<f32> = (0..n).map(|i| ((i * 7919 % 1000) as f32 / 500.0 - 1.0) * 0.7 + (i as f32 * 0.3).sin()).collect();
            let mut d = DynRealDft::new(0.0, &vec![C::default(); n / 2], n);
            x[..].real_fft_using(&mut d);
            for k in 0..=n / 2 {
                let (mut re, mut im) = (0f64, 0f64);
                for (i, v) in x.iter().enumerate() {
                    let (s, c) = (-TAU * (i * k % n) as f64 / n as f64).sin_cos();
                    (re, im) = (re + *v as f64 * c, im + *v as f64 * s);
                }
                assert!((d[k].re as f64 - re).abs() < 2e-3 && (d[k].im as f64 - im).abs() < 2e-3, "{n} bin {k}: {:?} {re} {im}", d[k]);
            }
            let mut back = vec![0.0; n];
            d.real_ifft_using(&mut back);
            assert!(back.iter().zip(&x).all(|(b, x)| (b / n as f32 - x).abs() < 1e-5), "{n}");
        }
    }
}

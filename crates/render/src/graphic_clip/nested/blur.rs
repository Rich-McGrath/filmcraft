//! Fractional box filtering on premultiplied group ink, in output pixels.
use crate::Image;
use rayon::prelude::*;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::graphic_clip) struct Blur {
    radii: [f32; 2],
    iterations: u8,
    repeat: Option<[i32; 4]>,
}

impl Blur {
    pub(in crate::graphic_clip) fn new(x: f32, y: f32, iterations: u8, repeat: Option<[i32; 4]>) -> Option<Self> {
        if !(1..=50).contains(&iterations) || ![x, y].iter().all(|v| (0.0..=4096.).contains(v)) || repeat.is_some_and(|[l, t, r, b]| l >= r || t >= b) {
            return None;
        }
        Some(Self { radii: [x, y], iterations, repeat })
    }

    // The tight image can occupy a small part of its composition. Grow by
    // the kernel support on each pass. Clamp only to actual repeat edges.
    pub(super) fn apply(self, src: &Image, x: i32, y: i32) -> Option<(Image, i32, i32)> {
        let [rx, ry] = self.radii;
        let passes = usize::from(self.iterations);
        let axes = usize::from(rx > 0.) + usize::from(ry > 0.);
        if axes == 0 || src.w == 0 || src.h == 0 {
            return None;
        }
        let [dx, dy] = self.radii.map(|v| v.ceil() as i32 * i32::from(self.iterations));
        let [left, top, right, bottom] = self.repeat.unwrap_or([i32::MIN, i32::MIN, i32::MAX, i32::MAX]);
        let end_x = x.checked_add(i32::try_from(src.w).ok()?)?;
        let end_y = y.checked_add(i32::try_from(src.h).ok()?)?;
        if end_x <= left || end_y <= top || x >= right || y >= bottom {
            return None;
        }
        let l = x.checked_sub(dx)?.max(left);
        let t = y.checked_sub(dy)?.max(top);
        let r = end_x.checked_add(dx)?.min(right);
        let b = end_y.checked_add(dy)?.min(bottom);
        let w = usize::try_from(r.checked_sub(l)?).ok()?;
        let h = usize::try_from(b.checked_sub(t)?).ok()?;
        let area = w.checked_mul(h)?;
        if area > 16 << 20 || w.max(h) > 65536 || area * passes * axes > 128 << 20 {
            return None;
        }
        let mut out = Image::new(w, h);
        if out.w != w {
            return None;
        }
        let len = (end_x.min(r) - x.max(l)) as usize * 4;
        for row in y.max(t)..end_y.min(b) {
            let from = ((row - y) as usize * src.w + (l - x).max(0) as usize) * 4;
            let to = ((row - t) as usize * w + (x - l).max(0) as usize) * 4;
            out.px[to..to + len].copy_from_slice(&src.px[from..from + len]);
        }
        if rx > 0. {
            rows(&mut out, rx, passes, [l == left, r == right]);
        }
        if ry > 0. {
            let mut tmp = Image::new(h, w);
            if tmp.w != h {
                return None;
            }
            transpose(&out, &mut tmp);
            rows(&mut tmp, ry, passes, [t == top, b == bottom]);
            transpose(&tmp, &mut out);
        }
        Some((out, l, t))
    }
}

fn transpose(src: &Image, dst: &mut Image) {
    let len = dst.w * 4;
    dst.px.par_chunks_mut(len * 32).enumerate().for_each(|(index, block)| {
        let x = index * 32;
        for y in 0..src.h {
            let start = (y * src.w + x) * 4;
            for (i, row) in block.chunks_exact_mut(len).enumerate() {
                let at = start + i * 4;
                row[y * 4..y * 4 + 4].copy_from_slice(&src.px[at..at + 4]);
            }
        }
    });
}

fn rows(img: &mut Image, radius: f32, passes: usize, repeat: [bool; 2]) {
    let width = img.w;
    img.px.par_chunks_exact_mut(width * 4).for_each_init(
        || vec![[0.; 4]; width],
        |scratch, raw| {
            let pixels = raw.as_chunks_mut::<4>().0;
            for _ in 0..passes {
                scratch.copy_from_slice(pixels);
                line(scratch, pixels, radius, repeat);
            }
        },
    );
}

// Only the two outermost pixels have fractional weights. Reuse those
// samples as the next incoming tap and the previous outgoing tap.
fn line(src: &[[f32; 4]], dst: &mut [[f32; 4]], radius: f32, [left, right]: [bool; 2]) {
    let n = radius as i32;
    let f = f64::from(radius.fract());
    let scale = 1. / (2. * f64::from(radius) + 1.);
    let sample = |at: i32| {
        if at < 0 {
            if left { src[0] } else { [0.; 4] }
        } else if let Some(&p) = src.get(at as usize) {
            p
        } else if right {
            src[src.len() - 1]
        } else {
            [0.; 4]
        }
    };
    let mut sum = [0_f64; 4];
    for p in &src[..src.len().min(n as usize + 1)] {
        for c in 0..4 {
            sum[c] += f64::from(p[c]);
        }
    }
    let lo = sample(-1);
    let hi = sample(src.len() as i32);
    for c in 0..4 {
        sum[c] += f64::from(n) * f64::from(lo[c]) + f64::from((n + 1 - src.len() as i32).max(0)) * f64::from(hi[c]);
    }
    let mut prev = lo;
    for (i, pixel) in dst.iter_mut().enumerate() {
        let next = sample(i as i32 + n + 1);
        let remove = sample(i as i32 - n);
        for c in 0..4 {
            pixel[c] = ((sum[c] + f * (f64::from(prev[c]) + f64::from(next[c]))) * scale) as f32;
            sum[c] += f64::from(next[c]) - f64::from(remove[c]);
        }
        prev = remove;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_impulse_preserves_premultiplied_energy_and_axis() {
        let src = Image::filled(1, 1, [0.25, 0., 0., 0.5]);
        let (image, x, y) = Blur::new(0., 0.5, 2, None).unwrap().apply(&src, 5, 3).unwrap();
        assert_eq!((x, y, image.w, image.h), (5, 1, 1, 5));
        for (i, v) in [1., 4., 6., 4., 1.].into_iter().enumerate() {
            assert_eq!(image.get(0, i), [v / 64., 0., 0., v / 32.]);
        }
    }

    #[test]
    fn repeat_only_clamps_at_real_composition_boundaries() {
        let src = Image::filled(1, 1, [1.; 4]);
        let blur = Blur::new(1., 0., 1, Some([0, 0, 8, 1])).unwrap();
        let (interior, x, _) = blur.apply(&src, 3, 0).unwrap();
        assert_eq!((x, interior.w), (2, 3));
        assert_eq!(interior.px, vec![1. / 3.; 12]);
        let (edge, x, _) = blur.apply(&src, 0, 0).unwrap();
        assert_eq!((x, edge.w), (0, 2));
        assert_eq!(edge.get(0, 0), [2. / 3.; 4]);
        assert_eq!(edge.get(1, 0), [1. / 3.; 4]);
        let (constant, _, _) = Blur::new(7.5, 2.75, 3, Some([0, 0, 1, 1])).unwrap().apply(&src, 0, 0).unwrap();
        assert_eq!(constant, src);
        assert!(Blur::new(1., 2., 0, None).is_none());
        assert!(Blur::new(1., f32::NAN, 2, None).is_none());
        assert!(Blur::new(4096., 4096., 50, None).unwrap().apply(&src, 0, 0).is_none());
    }
}

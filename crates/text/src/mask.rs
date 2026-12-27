//! Coverage-mask operations used for text and shape appearance: strokes (outer / centre / inner)
//! from an exact Euclidean distance transform, Gaussian-like blur for shadows, offsets.

use crate::raster::Mask;

/// Where a stroke sits relative to the shape's edge (Premiere's stroke types).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StrokeKind {
    #[default]
    Outer,
    Center,
    Inner,
}

const INF: f32 = 1e20;

/// 1-D squared distance transform (Felzenszwalb & Huttenlocher) of `f` into `d`.
fn edt_1d(f: &[f32], d: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut k = 0usize;
    v[0] = 0;
    z[0] = -INF;
    z[1] = INF;
    for q in 1..n {
        let fq = f[q] + (q * q) as f32;
        let mut s;
        loop {
            let p = v[k];
            s = (fq - (f[p] + (p * p) as f32)) / (2.0 * (q as f32 - p as f32));
            if s <= z[k] && k > 0 {
                k -= 1;
            } else {
                break;
            }
        }
        if s <= z[k] {
            // k == 0: q dominates everything so far
            v[0] = q;
            z[0] = -INF;
            z[1] = INF;
            continue;
        }
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = INF;
    }
    k = 0;
    for q in 0..n {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let p = v[k];
        let dq = q as f32 - p as f32;
        d[q] = (dq * dq + f[p]).min(INF);
    }
}

/// Euclidean distance (in pixels, between pixel centres) from every pixel to the nearest pixel
/// where `seed` is true.
fn edt(w: usize, h: usize, seed: impl Fn(usize) -> bool) -> Vec<f32> {
    let mut g = vec![INF; w * h];
    for (i, v) in g.iter_mut().enumerate() {
        if seed(i) {
            *v = 0.0;
        }
    }
    let n = w.max(h);
    let mut f = vec![0.0f32; n];
    let mut d = vec![0.0f32; n];
    let mut v = vec![0usize; n];
    let mut z = vec![0.0f32; n + 1];
    if w > 0 && h <= 4096 {
        binary_columns(&mut g, w);
    } else {
        for x in 0..w {
            for y in 0..h {
                f[y] = g[y * w + x];
            }
            edt_1d(&f[..h], &mut d[..h], &mut v[..h], &mut z[..h + 1]);
            for y in 0..h {
                g[y * w + x] = d[y];
            }
        }
    }
    for y in 0..h {
        f[..w].copy_from_slice(&g[y * w..y * w + w]);
        edt_1d(&f[..w], &mut d[..w], &mut v[..w], &mut z[..w + 1]);
        for x in 0..w {
            g[y * w + x] = d[x].sqrt();
        }
    }
    g
}

// The first pass has only binary costs (zero or INF). Count rows to the
// nearest seed above and below, visiting adjacent columns together. At up
// to 4096 rows all integer distances and their squares are exact in f32.
fn binary_columns(g: &mut [f32], w: usize) {
    let mut distance = vec![INF; w];
    for row in g.chunks_exact_mut(w) {
        for (v, d) in row.iter_mut().zip(&mut distance) {
            *d = (*d + 1.).min(*v);
            *v = *d;
        }
    }
    distance.fill(INF);
    for row in g.rchunks_exact_mut(w) {
        for (v, d) in row.iter_mut().zip(&mut distance) {
            *d = (*d + 1.).min(*v);
            *v = if *d == INF { INF } else { *d * *d };
        }
    }
}

/// Approximate signed distance to the shape edge: negative inside, positive outside, with
/// sub-pixel refinement from the coverage values.
pub fn signed_distance(m: &Mask) -> Vec<f32> {
    let (w, h) = (m.w, m.h);
    let outside = edt(w, h, |i| m.a[i] >= 0.5);
    let inside = edt(w, h, |i| m.a[i] < 0.5);
    (0..w * h)
        .map(|i| {
            let c = m.a[i];
            if c > 0.0 && c < 1.0 {
                0.5 - c
            } else if c >= 0.5 {
                -(inside[i] - 0.5).max(0.0)
            } else {
                (outside[i] - 0.5).max(0.0)
            }
        })
        .collect()
}

/// Stroke coverage of width `width` pixels around the shape in `m`.
pub fn stroke(m: &Mask, width: f32, kind: StrokeKind) -> Mask {
    if m.a.len() >= 16_384
        && let Some(result) = edge_stroke(m, width, kind)
    {
        return result;
    }
    dense_stroke(m, width, kind)
}

fn stroke_pixel(d: f32, c: f32, width: f32, kind: StrokeKind) -> f32 {
    let v = match kind {
        StrokeKind::Outer => (width + 0.5 - d).clamp(0.0, 1.0).max(c),
        StrokeKind::Center => (width / 2.0 + 0.5 - d.abs()).clamp(0.0, 1.0),
        StrokeKind::Inner => (width + 0.5 + d).clamp(0.0, 1.0).min(c),
    };
    if kind == StrokeKind::Outer { v } else { v.min(1.0) }
}

fn dense_stroke(m: &Mask, width: f32, kind: StrokeKind) -> Mask {
    if kind != StrokeKind::Center && !m.a.is_empty() {
        // An outer stroke includes all full pixels, and an inner stroke
        // cannot paint empty pixels. Partial coverage supplies its own
        // distance, so only one of the two transforms can affect the result.
        let outer = kind == StrokeKind::Outer;
        let mut a = if outer { edt(m.w, m.h, |i| m.a[i] >= 0.5) } else { edt(m.w, m.h, |i| m.a[i] < 0.5) };
        for (d, &c) in a.iter_mut().zip(&m.a) {
            let sd = if c > 0. && c < 1. {
                0.5 - c
            } else if outer {
                (*d - 0.5).max(0.)
            } else {
                -(*d - 0.5).max(0.)
            };
            *d = stroke_pixel(sd, c, width, kind);
        }
        return Mask { w: m.w, h: m.h, a };
    }
    let sd = signed_distance(m);
    let a = sd.iter().zip(&m.a).map(|(&d, &c)| stroke_pixel(d, c, width, kind)).collect();
    Mask { w: m.w, h: m.h, a }
}

// Pack the binary side of each edge. Repeat the last sample in a partial
// word so the right border of the canvas does not introduce an edge.
fn pack_row(row: &[f32], words: &mut [u16]) {
    let pack = |chunk: &[f32; 16]| chunk.iter().enumerate().fold(0, |bits, (i, &c)| bits | (u16::from(c >= 0.5) << i));
    let (blocks, tail) = row.as_chunks::<16>();
    for (word, block) in words.iter_mut().zip(blocks) {
        *word = pack(block);
    }
    if let Some(&last) = tail.last() {
        let mut block = [last; 16];
        block[..tail.len()].copy_from_slice(tail);
        words[blocks.len()] = pack(&block);
    }
}

// Compare 16 pixels with their four neighbors at once. Keep only three
// packed rows and visit boundary seeds in the original scanline order.
fn boundary_seeds(m: &Mask, kind: StrokeKind, mut visit: impl FnMut(usize, usize, bool) -> Option<()>) -> Option<()> {
    let mut current = vec![0u16; m.w.div_ceil(16)];
    pack_row(&m.a[..m.w], &mut current);
    let mut above = current.clone();
    let mut below = vec![0; current.len()];
    for y in 0..m.h {
        if y + 1 < m.h {
            pack_row(&m.a[(y + 1) * m.w..][..m.w], &mut below);
        } else {
            below.copy_from_slice(&current);
        }
        for (i, &word) in current.iter().enumerate() {
            let left = (word << 1) | if i == 0 { word & 1 } else { current[i - 1] >> 15 };
            let right = (word >> 1) | if i + 1 == current.len() { word & 0x8000 } else { current[i + 1] << 15 };
            let edges = (word ^ left) | (word ^ right) | (word ^ above[i]) | (word ^ below[i]);
            let mut seeds = match kind {
                StrokeKind::Outer => edges & word,
                StrokeKind::Inner => edges & !word,
                StrokeKind::Center => edges,
            };
            while seeds != 0 {
                let bit = seeds.trailing_zeros();
                let x = i * 16 + bit as usize;
                if x >= m.w {
                    break;
                }
                visit(x, y, word & (1 << bit) != 0)?;
                seeds &= seeds - 1;
            }
        }
        std::mem::swap(&mut above, &mut current);
        std::mem::swap(&mut current, &mut below);
    }
    Some(())
}

// The nearest pixel of opposite coverage must touch the boundary in
// at least one cardinal direction. Outside the stroke radius only the
// sign matters. Store squared distances in the narrow band around those
// boundary pixels, with the full transform as fallback on dense masks.
fn edge_stroke(m: &Mask, width: f32, kind: StrokeKind) -> Option<Mask> {
    let reach = if kind == StrokeKind::Center { width * 0.5 } else { width };
    if !(0.0..=16.).contains(&reach) || m.w == 0 || m.h == 0 {
        return None;
    }
    let radius = reach.ceil() as usize + 1;
    let mut budget = m.a.len().saturating_mul(12) / ((2 * radius + 1) * (2 * radius + 1));
    let mut distances = vec![u16::MAX; m.a.len()];
    boundary_seeds(m, kind, |x, y, seed| {
        budget = budget.checked_sub(1)?;
        for row in y.saturating_sub(radius)..=(y + radius).min(m.h - 1) {
            let dy = row.abs_diff(y);
            for col in x.saturating_sub(radius)..=(x + radius).min(m.w - 1) {
                let j = row * m.w + col;
                if (m.a[j] >= 0.5) != seed {
                    let dx = col.abs_diff(x);
                    distances[j] = distances[j].min((dx * dx + dy * dy) as u16);
                }
            }
        }
        Some(())
    })?;
    let a = distances
        .into_iter()
        .zip(&m.a)
        .map(|(d, &c)| {
            // Most of a large layer lies outside the narrow band.
            if d == u16::MAX && (c == 0. || c == 1.) {
                return if kind == StrokeKind::Outer { c } else { 0. };
            }
            // Preserve the dense transform's subpixel coverage and operation order.
            let sd = if c > 0. && c < 1. {
                0.5 - c
            } else {
                let v = (f32::from(d).sqrt() - 0.5).max(0.);
                if c >= 0.5 { -v } else { v }
            };
            stroke_pixel(sd, c, width, kind)
        })
        .collect();
    Some(Mask { w: m.w, h: m.h, a })
}

#[cfg(test)]
/// How a box-filter pass walks a mask: `lanes` independent lines of `count` samples, `stride`
/// apart within a line and `lane_stride` apart between lines.
#[derive(Clone, Copy)]
struct Lines {
    stride: usize,
    count: usize,
    lanes: usize,
    lane_stride: usize,
}

#[cfg(test)]
/// One running-sum box filter of radius `r` along every line of `src` into `dst`.
fn box_pass(src: &[f32], dst: &mut [f32], lines: Lines, r: usize) {
    let Lines { stride, count, lanes, lane_stride } = lines;
    let norm = 1.0 / (2 * r + 1) as f32;
    for l in 0..lanes {
        let base = l * lane_stride;
        let at = |i: isize| -> f32 { if i < 0 || i as usize >= count { 0.0 } else { src[base + i as usize * stride] } };
        let mut acc = 0.0f32;
        for i in -(r as isize)..=(r as isize) {
            acc += at(i);
        }
        for i in 0..count {
            dst[base + i * stride] = acc * norm;
            acc += at(i as isize + r as isize + 1) - at(i as isize - r as isize);
        }
    }
}

// Split off borders so the long interior loop reads two contiguous slices.
fn horizontal_pass(src: &[f32], dst: &mut [f32], w: usize, r: usize) {
    let norm = 1. / (2 * r + 1) as f32;
    for (row, out) in src.chunks_exact(w).zip(dst.chunks_exact_mut(w)) {
        let mut sum = row.iter().take(r + 1).fold(0., |a, x| a + x);
        let mut emit = |p: &mut f32, add: f32, sub: f32| {
            *p = sum * norm;
            sum += add - sub;
        };
        let left = r.min(w);
        let end = w.saturating_sub(r + 1).max(left);
        for (i, p) in out[..left].iter_mut().enumerate() {
            emit(p, row.get(i + r + 1).copied().unwrap_or(0.), 0.);
        }
        if left < end {
            for ((p, &a), &b) in out[left..end].iter_mut().zip(&row[2 * r + 1..]).zip(row) {
                emit(p, a, b);
            }
        }
        for (p, &b) in out[end..].iter_mut().zip(&row[end - left..]) {
            emit(p, 0., b);
        }
    }
}

// Keep the running sums of adjacent columns together. Each column
// accumulates in exactly the original order, with contiguous row reads.
fn vertical_pass(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let mut sums = vec![0f32; w];
    let norm = 1. / (2 * r + 1) as f32;
    for src_row in src.chunks_exact(w).take(r + 1) {
        for (s, x) in sums.iter_mut().zip(src_row) {
            *s += x;
        }
    }
    let zeros = vec![0f32; w];
    let row = |y: usize| if y < h { &src[y * w..(y + 1) * w] } else { zeros.as_slice() };
    for (y, dst_row) in dst.chunks_exact_mut(w).enumerate() {
        let add = row(y + r + 1);
        let sub = row(y.wrapping_sub(r));
        for x in 0..w {
            dst_row[x] = sums[x] * norm;
            sums[x] += add[x] - sub[x];
        }
    }
}

/// Blur a mask with three box passes per axis (≈ Gaussian of standard deviation `sigma`).
pub fn blur(m: &Mask, sigma: f32) -> Mask {
    blur_owned(m.clone(), sigma)
}

// For large shadows, keep the horizontally filtered rows in a ring instead
// of writing and reading a full-frame scratch plane six times. The source
// row for y + r + 1 is still intact when we overwrite y. Keep one extra
// row so the incoming and outgoing samples coexist for the exact same
// running-sum update as vertical_pass (including f32 rounding).
fn rolling_blur(m: &mut Mask, r: usize) {
    let (w, h) = (m.w, m.h);
    let n = 2 * r + 2;
    let mut ring = vec![0.; w * n];
    let mut sums = vec![0.; w];
    let zeros = vec![0.; w];
    let norm = 1. / (2 * r + 1) as f32;
    for _ in 0..3 {
        sums.fill(0.);
        let first = (r + 1) * w;
        horizontal_pass(&m.a[..first], &mut ring[..first], w, r);
        for row in ring[..first].chunks_exact(w) {
            for (s, x) in sums.iter_mut().zip(row) {
                *s += x;
            }
        }
        for y in 0..h {
            let incoming = y + r + 1;
            let add = if incoming < h {
                let start = (incoming % n) * w;
                horizontal_pass(&m.a[incoming * w..][..w], &mut ring[start..][..w], w, r);
                &ring[start..][..w]
            } else {
                &zeros
            };
            let sub = if y >= r { &ring[((y - r) % n) * w..][..w] } else { &zeros };
            let dst = &mut m.a[y * w..][..w];
            for x in 0..w {
                dst[x] = sums[x] * norm;
                sums[x] += add[x] - sub[x];
            }
        }
    }
}

/// Reuse the input allocation when the unblurred mask is no longer needed.
pub fn blur_owned(mut m: Mask, sigma: f32) -> Mask {
    if sigma < 0.3 || m.w == 0 || m.h == 0 {
        return m;
    }
    // box radius for 3 passes ≈ sigma * sqrt(3)
    let r = ((sigma * sigma + 1.0).sqrt().round() as usize).max(1);
    if m.a.len() >= 32768 && m.w >= 64 && r < m.h / 4 {
        rolling_blur(&mut m, r);
        return m;
    }
    let mut a = m.a;
    let mut b = vec![0.0f32; a.len()];
    for _ in 0..3 {
        horizontal_pass(&a, &mut b, m.w, r);
        std::mem::swap(&mut a, &mut b);
        vertical_pass(&a, &mut b, m.w, m.h, r);
        std::mem::swap(&mut a, &mut b);
    }
    Mask { w: m.w, h: m.h, a }
}

/// Shift a mask by whole pixels (content moving out is dropped).
pub fn offset(m: &Mask, dx: i32, dy: i32) -> Mask {
    let mut o = Mask::new(m.w, m.h);
    o.add(m, dx, dy);
    o
}

/// Translate shadow coverage onto an empty plane. As in Mask::add,
/// normalize each copied sample exactly once before any blur pass.
/// A spread or clipped shadow already owns its plane and can reuse it.
pub fn shadow_offset(source: std::borrow::Cow<'_, Mask>, dx: i32, dy: i32) -> Mask {
    use std::borrow::Cow;
    let (w, h) = (source.w, source.h);
    let (x, y) = (dx.unsigned_abs() as usize, dy.unsigned_abs() as usize);
    if x >= w || y >= h {
        return Mask::new(w, h);
    }
    let (left, right) = if dx > 0 { (x, w) } else { (0, w - x) };
    let (top, bottom) = if dy > 0 { (y, h) } else { (0, h - y) };
    let start = (y * w) * usize::from(dy < 0) + x * usize::from(dx < 0);
    let dest = top * w + left;
    let len = (bottom - top) * w - x;
    match source {
        Cow::Borrowed(m) => {
            // Assign instead of reading back the cleared destination.
            let mut out = Mask::new(w, h);
            for (dst, src) in out.a[dest..dest + len].chunks_mut(w).zip(m.a[start..start + len].chunks(w)) {
                for (d, s) in dst[..w - x].iter_mut().zip(src) {
                    *d = if *s == 0. { 0. } else { s.min(1.) };
                }
            }
            out
        }
        Cow::Owned(mut m) => {
            if start != dest {
                // A single memmove also copies the inter-row gutters.
                // Clear them below, keeping only the intersection.
                m.a.copy_within(start..start + len, dest);
            }
            m.a[..top * w].fill(0.);
            m.a[bottom * w..].fill(0.);
            for row in m.a[top * w..bottom * w].chunks_exact_mut(w) {
                row[..left].fill(0.);
                row[right..].fill(0.);
                for v in &mut row[left..right] {
                    *v = if *v == 0. { 0. } else { v.min(1.) };
                }
            }
            m
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::{Path, fill};

    #[test]
    fn owned_and_borrowed_shadow_offsets_match_add_at_all_edges() {
        use std::borrow::Cow;
        for (w, h) in [(0, 0), (0, 8), (1, 1), (7, 1), (1, 5), (17, 13)] {
            let mut m = Mask::new(w, h);
            for (i, v) in m.a.iter_mut().enumerate() {
                *v = [-0.0, 0.0, 1.2, 0.25, 0.75, f32::NAN, -0.01, 1.0, 0.9][i % 9];
            }
            for dy in -14..=14 {
                for dx in -18..=18 {
                    let reference = offset(&m, dx, dy);
                    for source in [Cow::Borrowed(&m), Cow::Owned(m.clone())] {
                        let actual = shadow_offset(source, dx, dy);
                        assert!(actual.a.iter().map(|v| v.to_bits()).eq(reference.a.iter().map(|v| v.to_bits())), "{w}x{h} {dx} {dy}");
                    }
                }
            }
        }
    }

    #[test]
    fn shifted_spread_reuses_its_plane_and_blurs_identically() {
        let m = fill(&Path::rect(6.25, 9., 181., 93.75), 270, 150, 0., 0.);
        for width in [0.1, 1.75, 18.] {
            let spread = stroke(&m, width, StrokeKind::Outer);
            let expected = blur_owned(offset(&spread, -8, 9), 2.5);
            let allocation = spread.a.as_ptr();
            let shifted = shadow_offset(std::borrow::Cow::Owned(spread), -8, 9);
            assert_eq!(allocation, shifted.a.as_ptr());
            assert!(blur_owned(shifted, 2.5) == expected);
        }
    }

    #[test]
    fn binary_column_scans_match_parabolic_transform() {
        let (w, h) = (11, 4096);
        let mut g = vec![INF; w * h];
        for y in 0..h {
            for x in 1..w {
                if (x == 1 && y == 0) || (x == 2 && y == h - 1) || (x > 2 && (y * 17 + x) % (x * 23) < x) {
                    g[y * w + x] = 0.;
                }
            }
        }
        let source = g.clone();
        binary_columns(&mut g, w);
        let mut expected = vec![0.; h];
        let mut v = vec![0; h];
        let mut z = vec![0.; h + 1];
        for x in 0..w {
            let column = source.chunks_exact(w).map(|row| row[x]).collect::<Vec<_>>();
            edt_1d(&column, &mut expected, &mut v, &mut z);
            for y in 0..h {
                assert_eq!(g[y * w + x], expected[y], "({x},{y})");
            }
        }
    }

    #[test]
    fn one_sided_strokes_match_two_distance_fields() {
        let mut m = Mask::new(259, 137);
        for (i, c) in m.a.iter_mut().enumerate() {
            let (x, y) = (i % m.w, i / m.w);
            *c = if x == y {
                0.375
            } else if x < y {
                1.
            } else {
                0.
            };
        }
        let sd = signed_distance(&m);
        for width in [0., 1.5, 18.25, 64.] {
            for kind in [StrokeKind::Outer, StrokeKind::Inner] {
                let actual = dense_stroke(&m, width, kind);
                for ((&d, &c), &value) in sd.iter().zip(&m.a).zip(&actual.a) {
                    assert_eq!(value, stroke_pixel(d, c, width, kind));
                }
            }
        }
    }

    #[test]
    fn packed_stroke_seeds_match_clipped_neighbors() {
        for w in [1, 2, 15, 16, 17, 31, 32, 33, 65, 513] {
            for h in [1, 2, 21] {
                let mut m = Mask::new(w, h);
                for (i, c) in m.a.iter_mut().enumerate() {
                    *c = [0., 0.49, 0.5, 0.51, 1., f32::NAN, 0., 1., 1.][(i * 5 + i / 17) % 9];
                }
                let inside = |x: usize, y: usize| m.a[y * w + x] >= 0.5;
                for kind in [StrokeKind::Outer, StrokeKind::Center, StrokeKind::Inner] {
                    let mut expected = Vec::new();
                    for y in 0..h {
                        for x in 0..w {
                            let seed = inside(x, y);
                            if (kind == StrokeKind::Outer && !seed) || (kind == StrokeKind::Inner && seed) {
                                continue;
                            }
                            if (x > 0 && inside(x - 1, y) != seed)
                                || (x + 1 < w && inside(x + 1, y) != seed)
                                || (y > 0 && inside(x, y - 1) != seed)
                                || (y + 1 < h && inside(x, y + 1) != seed)
                            {
                                expected.push((x, y, seed));
                            }
                        }
                    }
                    let mut actual = Vec::new();
                    boundary_seeds(&m, kind, |x, y, seed| {
                        actual.push((x, y, seed));
                        Some(())
                    })
                    .unwrap();
                    assert_eq!(actual, expected, "{w} × {h} {kind:?}");
                }
            }
        }
    }

    #[test]
    fn packed_strokes_match_dense_across_word_boundaries() {
        for w in [256, 257] {
            let mut m = Mask::new(w, 151);
            for (y, row) in m.a.chunks_exact_mut(w).enumerate() {
                let start = y / 16 * 16;
                row[start..].fill(1.);
                row[start] = [0.2, 0.5, 0.8][y % 3];
                row[w - 1] = if y >= 100 { 0. } else { 1. };
            }
            for kind in [StrokeKind::Outer, StrokeKind::Center, StrokeKind::Inner] {
                let actual = edge_stroke(&m, 2.5, kind).unwrap();
                let expected = dense_stroke(&m, 2.5, kind);
                assert!(actual.a.iter().zip(expected.a).all(|(a, b)| a.to_bits() == b.to_bits()), "{w} {kind:?}");
            }
        }
    }

    #[test]
    fn narrow_strokes_match_full_distance_transform() {
        let mut m = Mask::new(521, 321);
        for y in 0..m.h {
            for x in 0..m.w {
                let d = x as f32 - y as f32 * 0.83;
                m.a[y * m.w + x] = if (10.0..=170.).contains(&d) {
                    1.
                } else if (170.0..171.).contains(&d) {
                    171. - d
                } else {
                    0.
                };
            }
        }
        for width in [0., 0.5, 1., 2.75, 7., 13.] {
            for kind in [StrokeKind::Outer, StrokeKind::Center, StrokeKind::Inner] {
                let fast = edge_stroke(&m, width, kind).unwrap();
                let full = dense_stroke(&m, width, kind);
                assert!(fast.a == full.a, "{width} {kind:?}");
            }
        }
        for (i, v) in m.a.iter_mut().enumerate() {
            *v = (i % 2) as f32;
        }
        assert!(edge_stroke(&m, 8., StrokeKind::Center).is_none());
        assert!(stroke(&m, 8., StrokeKind::Center).a == dense_stroke(&m, 8., StrokeKind::Center).a);
    }

    #[test]
    fn vertical_blur_matches_column_sums() {
        let (w, h) = (257, 51);
        let src = (0..w * h).map(|i| (i % 73) as f32 / 72.).collect::<Vec<_>>();
        for r in [1, 3, 15, 51, 94] {
            let mut a = vec![0.; w * h];
            let mut b = a.clone();
            box_pass(&src, &mut a, Lines { stride: w, count: h, lanes: w, lane_stride: 1 }, r);
            vertical_pass(&src, &mut b, w, h, r);
            assert!(a == b);
        }
    }

    #[test]
    fn distance_transform_is_euclidean() {
        let d = edt(9, 9, |i| i == 4 * 9 + 4);
        assert_eq!(d[4 * 9 + 4], 0.0);
        assert!((d[4 * 9 + 7] - 3.0).abs() < 1e-5);
        assert!((d[0] - (32.0f32).sqrt()).abs() < 1e-4);
        let none = edt(3, 3, |_| false);
        assert!(none.iter().all(|&v| v > 1e5));
    }

    #[test]
    fn strokes_sit_outside_centre_and_inside() {
        let m = fill(&Path::rect(10.0, 10.0, 30.0, 30.0), 40, 40, 0.0, 0.0);
        let outer = stroke(&m, 4.0, StrokeKind::Outer);
        assert!(outer.get(7, 20) > 0.99, "outer covers 3px outside");
        assert!(outer.get(4, 20) < 0.01);
        assert!(outer.get(20, 20) > 0.99, "outer includes the fill area");
        let inner = stroke(&m, 4.0, StrokeKind::Inner);
        assert!(inner.get(12, 20) > 0.99 && inner.get(7, 20) < 0.01 && inner.get(20, 20) < 0.01);
        let centre = stroke(&m, 4.0, StrokeKind::Center);
        assert!(centre.get(9, 20) > 0.99 && centre.get(11, 20) > 0.99 && centre.get(20, 20) < 0.01 && centre.get(5, 20) < 0.01);
    }

    #[test]
    fn horizontal_edges_match_zero_padded_boxes() {
        for w in [1, 2, 3, 8, 13, 64, 217] {
            let src: Vec<_> = (0..w * 4).map(|i| ((i * 13) % 39) as f32 / 39.).collect();
            for r in [1, 2, 3, 6, 11, 64] {
                let mut a = vec![0.; src.len()];
                let mut b = a.clone();
                box_pass(&src, &mut a, Lines { stride: 1, count: w, lanes: 4, lane_stride: w }, r);
                horizontal_pass(&src, &mut b, w, r);
                assert_eq!(a, b);
            }
        }
    }

    #[test]
    fn rolling_shadow_matches_full_planes_at_each_border() {
        for (w, h) in [(67, 77), (512, 257)] {
            let src = Mask { w, h, a: (0..w * h).map(|i| ((i * 137) % 311) as f32 / 310.).collect() };
            for r in [1, 3, 8, 16] {
                let mut actual = src.clone();
                let mut expected = src.clone();
                let mut tmp = vec![0.; w * h];
                for _ in 0..3 {
                    horizontal_pass(&expected.a, &mut tmp, w, r);
                    vertical_pass(&tmp, &mut expected.a, w, h, r);
                }
                rolling_blur(&mut actual, r);
                assert!(actual.a == expected.a);
            }
        }
    }

    #[test]
    fn blur_keeps_mass() {
        let m = fill(&Path::rect(20.0, 20.0, 30.0, 30.0), 50, 50, 0.0, 0.0);
        let b = blur(&m, 3.0);
        let (s0, s1): (f32, f32) = (m.a.iter().sum(), b.a.iter().sum());
        assert!((s0 - s1).abs() < 0.5, "{s0} {s1}");
        assert!(b.get(18, 25) > 0.05 && b.get(25, 25) < 1.0);
        let o = offset(&m, 5, -5);
        assert!(o.get(33, 18) > 0.9);
    }
}

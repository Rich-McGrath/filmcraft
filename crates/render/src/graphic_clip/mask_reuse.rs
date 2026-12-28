//! Identical sampled matte stacks on neighboring grid passes share one
//! immutable coverage plane. The rendered grid itself is always independent.
use super::{
    Mask, Xform,
    native_mask::{self, Sample},
    stage_d::{self, Field},
};
use std::{cell::RefCell, rc::Rc, sync::LazyLock};

type Window = (i32, i32, usize, usize);
const LIMIT: usize = 40 << 20;
static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("FILMCRAFT_DISABLE_MASK_REUSE").as_deref() != Some(std::ffi::OsStr::new("1")));
struct Entry {
    samples: Vec<Sample>,
    matrix: [u32; 6],
    window: Window,
    alpha: Rc<Mask>,
    carrier: Option<([[u32; 2]; 4], Rc<Mask>)>,
}

// Off outside a frame. A worker may enter another frame while waiting
// for a parallel fill, so never hold a TLS borrow during rasterization.
enum Slot {
    Off,
    Empty,
    Ready(Entry),
}
thread_local! { static LOCAL: RefCell<Slot> = const { RefCell::new(Slot::Off) }; }

#[must_use]
pub(super) struct Frame(Slot);
impl Frame {
    pub(super) fn begin() -> Self {
        Self::enter(*ENABLED)
    }
    fn enter(enabled: bool) -> Self {
        Self(LOCAL.with(|v| v.replace(if enabled { Slot::Empty } else { Slot::Off })))
    }
}
impl Drop for Frame {
    fn drop(&mut self) {
        LOCAL.with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.0));
    }
}

pub(super) fn compute(samples: &[Sample], matrix: &Xform, window: Window) -> Option<Mask> {
    stage_d::window(samples, matrix, window);
    let _timing = stage_d::timer(Field::Mask);
    let (x, y, w, h) = window;
    native_mask::coverage(samples, matrix, (x, y), w, h)
}

pub(super) fn grid(samples: &[Sample], matrix: &Xform, window: Window) -> Option<Rc<Mask>> {
    let bits = matrix.map(f32::to_bits);
    let cached = LOCAL.with(|slot| {
        if let Slot::Ready(entry) = &*slot.borrow()
            && entry.window == window
            && entry.matrix == bits
            && entry.samples == samples
        {
            return Some(entry.alpha.clone());
        }
        None
    });
    if let Some(alpha) = cached {
        stage_d::record(Field::MaskReused, 1);
        return Some(alpha);
    }
    let alpha = Rc::new(compute(samples, matrix, window)?);
    if alpha.a.capacity() * size_of::<f32>() + samples.iter().map(Sample::storage_bytes).sum::<usize>() <= LIMIT {
        LOCAL.with(|slot| {
            let mut slot = slot.borrow_mut();
            if !matches!(*slot, Slot::Off) {
                *slot = Slot::Ready(Entry { samples: samples.to_vec(), window, matrix: bits, alpha: alpha.clone(), carrier: None });
            }
        })
    }
    Some(alpha)
}

// A transformed grid often has a sheared rectangular carrier. Its
// coverage depends on the flattened device path and raster window.
// Compare the exact four points rather than rounded bounds. Complex
// and multi-contour paths retain their usual independent rasterization.
pub(super) fn carrier(path: &filmcraft_text::Path, window: Window) -> Rc<Mask> {
    let key = match path.contours.as_slice() {
        [points] => <&[(f32, f32); 4]>::try_from(points.as_slice()).ok().map(|p| p.map(|(x, y)| [x.to_bits(), y.to_bits()])),
        _ => None,
    };
    if let Some(key) = key
        && let Some(hit) = LOCAL.with(|slot| {
            if let Slot::Ready(entry) = &*slot.borrow()
                && entry.window == window
                && let Some((cached, plane)) = &entry.carrier
                && *cached == key
            {
                return Some(plane.clone());
            }
            None
        })
    {
        return hit;
    }
    let (x, y, w, h) = window;
    let mut mask = Mask::new(w, h);
    super::fill_into(path, &mut mask, -x as f32, -y as f32);
    let mask = Rc::new(mask);
    if let Some(key) = key {
        let bytes = mask.a.capacity() * size_of::<f32>();
        LOCAL.with(|slot| {
            if let Slot::Ready(entry) = &mut *slot.borrow_mut()
                && entry.window == window
                && entry.alpha.a.capacity() * size_of::<f32>() + entry.samples.iter().map(Sample::storage_bytes).sum::<usize>() + bytes <= LIMIT
            {
                entry.carrier = Some((key, mask.clone()));
            }
        });
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;
    const MATRIX: Xform = [1., 0., 0., 1., 0., 0.];
    const RECT: Window = (0, 0, 8, 8);
    fn triangle() -> Vec<Sample> {
        native_mask::group(r#"[{"mode":"add","keys":[{"tick":0,"vertices":[[1,1,0,0,0,0],[5,1,0,0,0,0],[2,6,0,0,0,0]]}]}]"#, super::super::Tick::ZERO).unwrap()
    }

    #[test]
    fn sheared_carriers_reuse_only_exact_paths_in_the_same_frame() {
        let samples = triangle();
        let path = filmcraft_text::Path::rect(0.5, 1., 5.75, 7.).transformed(&[1., 0., 0.25, 1., -0.75, 0.]);
        let reference = |p: &filmcraft_text::Path, (x, y, w, h): Window| super::super::layer_cover(None, Some(p), &MATRIX, (x, y), (w, h));
        let _scope = Frame::enter(true);
        grid(&samples, &MATRIX, RECT).unwrap();
        let first = carrier(&path, RECT);
        assert_eq!(*first, reference(&path, RECT));
        assert!(Rc::ptr_eq(&first, &carrier(&path.clone(), RECT)));
        {
            let _nested = Frame::enter(true);
            grid(&samples, &MATRIX, RECT).unwrap();
            assert!(!Rc::ptr_eq(&first, &carrier(&path, RECT)));
        }
        assert!(Rc::ptr_eq(&first, &carrier(&path, RECT)));
        let mut edited = path.clone();
        edited.contours[0][1].0 -= 0.25;
        let changed = carrier(&edited, RECT);
        assert!(!Rc::ptr_eq(&first, &changed));
        assert_eq!(*changed, reference(&edited, RECT));
        assert_ne!(*changed, *first);
        let shifted = (1, -1, 8, 8);
        assert_eq!(*carrier(&edited, shifted), reference(&edited, shifted));
        let mut compound = edited.clone();
        compound.contours.push(path.contours[0].clone());
        assert_eq!(*carrier(&compound, RECT), reference(&compound, RECT));
    }

    #[test]
    fn neighboring_passes_share_only_equal_coverage() {
        let _scope = Frame::enter(true);
        let mut samples = triangle();
        let original = grid(&samples, &MATRIX, RECT).unwrap();
        assert!(original.a.iter().any(|&x| x > 0.));
        assert!(Rc::ptr_eq(&original, &grid(&samples.clone(), &MATRIX, RECT).unwrap()));
        let mut shifted = MATRIX;
        shifted[4] = 1.;
        let other = grid(&samples, &shifted, RECT).unwrap();
        assert_ne!(original, other);
        let moved = grid(&samples, &shifted, (1, 0, 8, 8)).unwrap();
        assert_eq!(original, moved);
        samples[0].opacity = 0.5;
        let faded = grid(&samples, &shifted, (1, 0, 8, 8)).unwrap();
        assert_ne!(moved, faded);
        assert_eq!(*faded, compute(&samples, &shifted, (1, 0, 8, 8)).unwrap());
        assert_eq!(grid(&samples, &shifted, (1, 0, 3, 8)).unwrap().w, 3);
    }

    #[test]
    fn frames_restore_outer_scope_and_release_coverage() {
        let samples = triangle();
        let get = || grid(&samples, &MATRIX, RECT).unwrap();
        let scope = Frame::enter(true);
        let first = get();
        {
            let _nested = Frame::enter(true);
            assert!(!Rc::ptr_eq(&first, &get()));
        }
        {
            let _disabled = Frame::enter(false);
            assert!(!Rc::ptr_eq(&get(), &get()));
            assert_eq!(first, get());
        }
        assert!(Rc::ptr_eq(&first, &get()));
        drop(scope);
        assert_eq!(Rc::strong_count(&first), 1);
    }
}

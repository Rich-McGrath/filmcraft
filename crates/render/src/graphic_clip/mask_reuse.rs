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
                *slot = Slot::Ready(Entry { samples: samples.to_vec(), window, matrix: bits, alpha: alpha.clone() });
            }
        })
    }
    Some(alpha)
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

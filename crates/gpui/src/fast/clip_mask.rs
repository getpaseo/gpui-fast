//! The mask the window draws under: a rectangle, optionally narrowed by one
//! rounded rectangle.

use crate::{Bounds, ContentMask, Corners, Pixels, Point, ScaledPixels};
use std::fmt::Debug;

/// Runs `f` under `mask`, as [`crate::Window::with_clip_mask`] does.
pub(crate) fn with_clip_mask<R>(
    window: &mut crate::Window,
    mask: Option<ClipMask<Pixels>>,
    f: impl FnOnce(&mut crate::Window) -> R,
) -> R {
    window.with_clip_mask(mask, f)
}

/// The window's mask scaled to device pixels, its rectangle snapped outward to whole device pixels.
pub(crate) fn snapped(window: &crate::Window) -> ClipMask<ScaledPixels> {
    let mask = window.clip_mask();
    mask.scale(window.scale_factor())
        .with_bounds(window.cover_bounds(mask.bounds))
}

impl<P: Clone + Debug + Default + PartialEq> From<ContentMask<P>> for ClipMask<P> {
    fn from(mask: ContentMask<P>) -> Self {
        ClipMask::new(mask.bounds)
    }
}

impl<P: Clone + Debug + Default + PartialEq> From<ClipMask<P>> for ContentMask<P> {
    /// The mask's rectangle; its rounding, if any, is dropped.
    fn from(mask: ClipMask<P>) -> Self {
        ContentMask {
            bounds: mask.bounds,
        }
    }
}

/// The mask the window draws under: a rectangle, optionally narrowed by one rounded rectangle.
/// Set with [`crate::Window::with_clip_mask`]; [`crate::Window::with_content_mask`] sets the rectangle alone. The two are kept apart
/// because a rectangle that cuts into a rounded one moves its edges but not its corners: content
/// scrolled half out of a rounded container is still rounded where the container is, not where the
/// rectangle ends.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct ClipMask<P: Clone + Debug + Default + PartialEq> {
    /// The bounds
    pub bounds: Bounds<P>,
    /// The rounded rectangle content must also be inside. Ignored while every radius is zero.
    pub rounded_bounds: Bounds<P>,
    /// The corner radii of `rounded_bounds`.
    pub corner_radii: Corners<P>,
}

impl<P: Clone + Debug + Default + PartialEq> ClipMask<P> {
    /// A rectangular mask.
    pub fn new(bounds: Bounds<P>) -> Self {
        ClipMask {
            bounds,
            rounded_bounds: Bounds::default(),
            corner_radii: Corners::default(),
        }
    }

    /// `self` with its rectangle replaced by `bounds`, keeping its rounded rectangle.
    pub fn with_bounds(&self, bounds: Bounds<P>) -> Self {
        ClipMask {
            bounds,
            ..self.clone()
        }
    }

    /// Whether the mask has a rounded rectangle.
    pub fn is_rounded(&self) -> bool {
        let zero = P::default();
        self.corner_radii.top_left != zero
            || self.corner_radii.top_right != zero
            || self.corner_radii.bottom_right != zero
            || self.corner_radii.bottom_left != zero
    }
}

impl ClipMask<Pixels> {
    /// A mask that also clips to `bounds` rounded by `corner_radii`.
    pub fn rounded(bounds: Bounds<Pixels>, corner_radii: Corners<Pixels>) -> Self {
        ClipMask {
            bounds,
            rounded_bounds: bounds,
            corner_radii,
        }
    }

    /// Scale the content mask's pixel units by the given scaling factor.
    pub fn scale(&self, factor: f32) -> ClipMask<ScaledPixels> {
        ClipMask {
            bounds: self.bounds.scale(factor),
            rounded_bounds: self.rounded_bounds.scale(factor),
            corner_radii: self.corner_radii.scale(factor),
        }
    }

    /// Intersect the content mask with the given content mask.
    ///
    /// Only one rounded rectangle is kept: `self`'s if it has one, as the mask nested inside
    /// `other`, and `other`'s otherwise.
    pub fn intersect(&self, other: &Self) -> Self {
        let bounds = self.bounds.intersect(&other.bounds);
        let rounded = if self.is_rounded() { self } else { other };
        ClipMask {
            bounds,
            rounded_bounds: rounded.rounded_bounds,
            corner_radii: rounded.corner_radii,
        }
    }
}

impl ClipMask<ScaledPixels> {
    /// `self` moved by `delta`. A mask with no rounded rectangle keeps its unused one as it is,
    /// so it stays equal to the same mask built in place.
    pub fn translate(&self, delta: Point<ScaledPixels>) -> Self {
        let move_by = |bounds: Bounds<ScaledPixels>| Bounds {
            origin: bounds.origin + delta,
            size: bounds.size,
        };
        ClipMask {
            bounds: move_by(self.bounds),
            rounded_bounds: if self.is_rounded() {
                move_by(self.rounded_bounds)
            } else {
                self.rounded_bounds
            },
            corner_radii: self.corner_radii,
        }
    }

    /// Narrows `self` to `outer`, adopting `outer`'s rounded rectangle when `self` has none.
    pub fn clip_to(&mut self, outer: &Self) {
        self.bounds = self.bounds.intersect(&outer.bounds);
        if !self.is_rounded() && outer.is_rounded() {
            self.rounded_bounds = outer.rounded_bounds;
            self.corner_radii = outer.corner_radii;
        }
    }
}

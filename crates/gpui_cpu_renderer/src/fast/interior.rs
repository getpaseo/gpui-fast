//! Drawing the inside of a solid quad a row at a time.
//!
//! Away from its border, its rounded corners and the edges of the rounded
//! clips around it, every pixel of a quad with a solid fill shades to that
//! fill: `quad_color` takes an early return with a mask alpha of one, and each
//! clip's coverage is one. This finds, for a row, columns that are certainly
//! there, so they get the colour without the shader; the rest of the row is
//! shaded pixel by pixel as before. The columns keep a pixel clear of where
//! the shader's result could change, far more than the rounding of its
//! arithmetic, so a pixel comes out the same either way.

use gpui::{Bounds, Corners, Edges, ScaledPixels};

use crate::shade::{self, Rgba, RoundedClip, V2, v2};

/// Pixels kept clear of where the shader's result could change.
const SPARE: f32 = 1.;

/// Where pixel centres are inside one shape: `min..max`, less its corners.
/// A corner is where a centre past it on one axis must also be past it on the
/// other: top left, top right, bottom right, bottom left, as (x, y).
#[derive(Clone, Copy, Debug)]
struct Inside {
    min: V2,
    max: V2,
    corners: [V2; 4],
}

impl Inside {
    fn new(min: V2, max: V2, reach: [Option<V2>; 4], edge_min: V2, edge_max: V2) -> Self {
        let corners = [
            reach[0].map_or(v2(f32::NEG_INFINITY, f32::NEG_INFINITY), |r| edge_min + r),
            reach[1].map_or(v2(f32::INFINITY, f32::NEG_INFINITY), |r| {
                v2(edge_max.x - r.x, edge_min.y + r.y)
            }),
            reach[2].map_or(v2(f32::INFINITY, f32::INFINITY), |r| edge_max - r),
            reach[3].map_or(v2(f32::NEG_INFINITY, f32::INFINITY), |r| {
                v2(edge_min.x + r.x, edge_max.y - r.y)
            }),
        ];
        Self { min, max, corners }
    }

    /// The centres `x` inside on the row of centre `y`, as `low..high`.
    fn columns(&self, y: f32) -> Option<(f32, f32)> {
        if !(y > self.min.y && y < self.max.y) {
            return None;
        }
        let [top_left, top_right, bottom_right, bottom_left] = self.corners;
        let mut low = self.min.x;
        let mut high = self.max.x;
        if y < top_left.y {
            low = low.max(top_left.x);
        }
        if y < top_right.y {
            high = high.min(top_right.x);
        }
        if y > bottom_right.y {
            high = high.min(bottom_right.x);
        }
        if y > bottom_left.y {
            low = low.max(bottom_left.x);
        }
        (low < high).then_some((low, high))
    }
}

/// Where a solid quad, inside its rounded clips, is one colour.
pub(crate) struct Interior {
    /// The straight colour the shader gives there.
    pub color: Rgba,
    parts: Vec<Inside>,
}

impl Interior {
    /// For a quad with a solid fill and a rectangular content mask; the caller
    /// checks that it is drawn without a transform or colour filter.
    pub(crate) fn of_quad(
        quad: &gpui::Quad,
        fill: &shade::Fill,
        clips: &[RoundedClip],
    ) -> Option<Self> {
        let color = fill.solid()?;
        if !shade::mask_is_rectangular(&quad.content_mask) {
            return None;
        }
        let mut parts = Vec::with_capacity(clips.len() + 1);
        parts.push(quad_inside(&quad.bounds, &quad.border_widths, &quad.corner_radii));
        for clip in clips {
            parts.push(clip_inside(clip)?);
        }
        Some(Self { color, parts })
    }

    /// The pixels of row `y` whose centres are inside everything, as
    /// `start..end`.
    pub(crate) fn pixels(&self, y: i32) -> Option<(i32, i32)> {
        let centre = y as f32 + 0.5;
        let (mut low, mut high) = (f32::NEG_INFINITY, f32::INFINITY);
        for part in &self.parts {
            let (l, h) = part.columns(centre)?;
            low = low.max(l);
            high = high.min(h);
        }
        // Centres x + 0.5 with low < x + 0.5 < high
        let start = (low - 0.5).floor() + 1.;
        let end = (high - 0.5).ceil();
        (start.is_finite() && end.is_finite() && start < end).then(|| (start as i32, end as i32))
    }
}

/// Inside the quad's border and away from its rounded corners: where
/// `quad_color` is within its inner straight border and not near a corner.
fn quad_inside(
    bounds: &Bounds<ScaledPixels>,
    widths: &Edges<ScaledPixels>,
    radii: &Corners<ScaledPixels>,
) -> Inside {
    let (o, s) = (shade::origin(bounds), shade::size(bounds));
    let end = o + s;
    // `quad_color` takes a side without a border to reach half a pixel past the edge
    let inset = |width: f32| if width == 0. { -0.5 } else { width } + 0.5 + SPARE;
    let reach = |radius: f32| (radius > 0.).then(|| V2::splat(radius + SPARE));
    Inside::new(
        v2(o.x + inset(widths.left.0), o.y + inset(widths.top.0)),
        v2(end.x - inset(widths.right.0), end.y - inset(widths.bottom.0)),
        [
            reach(radii.top_left.0),
            reach(radii.top_right.0),
            reach(radii.bottom_right.0),
            reach(radii.bottom_left.0),
        ],
        o,
        end,
    )
}

/// Where a rounded clip's coverage is one: half a pixel inside its edges and
/// out of its corners' ellipses' boxes.
fn clip_inside(clip: &RoundedClip) -> Option<Inside> {
    let extent = clip.max - clip.min;
    if extent.x <= 0. || extent.y <= 0. {
        return None;
    }
    let inset = V2::splat(0.5 + SPARE);
    let reach = |index: usize| {
        let radius = v2(clip.horizontal[index], clip.vertical[index]);
        (radius.x > 0. && radius.y > 0.).then(|| radius + V2::splat(SPARE))
    };
    Some(Inside::new(
        clip.min + inset,
        clip.max - inset,
        [reach(0), reach(1), reach(2), reach(3)],
        clip.min,
        clip.max,
    ))
}

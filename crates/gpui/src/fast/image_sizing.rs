//! When an image element takes its shape from the image.

use crate::{Length, Size};

/// Whether an image element's style gives both of its dimensions, leaving the
/// image's own aspect ratio nothing to decide.
///
/// The ratio must not be given to taffy then: its leaf layout takes
/// `max(height, width / ratio)`, which grows a box wider than the image's
/// shape past the height it was given.
///
/// A percentage counts as given, though one of a parent with no size of its own
/// resolves to nothing, and the image then has no size in that direction.
pub(crate) fn has_definite_size(size: &Size<Length>) -> bool {
    !matches!(size.width, Length::Auto) && !matches!(size.height, Length::Auto)
}

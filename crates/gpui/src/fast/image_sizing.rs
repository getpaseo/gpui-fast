//! When an image element takes its shape from the image.
//!
//! Taffy lays out a node without children as `max(height, width / ratio)`,
//! which grows a box wider than the image's shape past the height it was
//! given. Its block, flex and grid layouts take only a missing dimension from
//! the ratio, as a browser does.

use crate::{
    App, DefiniteLength, Display, ElementId, LayoutId, Length, Pixels, SharedString, Size, Style,
    Window, px,
};

/// Gives `style` the ratio of an image of `image_size`, where the style leaves
/// it something to decide. A ratio the caller set is left alone.
///
/// Two lengths leave nothing, so they get no ratio. Two dimensions with a
/// percentage among them might: a percentage of a parent with no size of its
/// own resolves to nothing, and only layout finds that out. Returns whether
/// the ratio is there for that case alone, which [`request_layout`] has to be
/// told.
pub(crate) fn supply_ratio(style: &mut Style, image_size: Size<Pixels>) -> bool {
    if style.aspect_ratio.is_some() {
        return false;
    }

    let is_auto = |length| matches!(length, Length::Auto);
    let is_percentage = |length| matches!(length, Length::Definite(DefiniteLength::Fraction(_)));
    let Size { width, height } = style.size;
    let takes_a_side_from_the_image = is_auto(width) || is_auto(height);
    if !takes_a_side_from_the_image && !is_percentage(width) && !is_percentage(height) {
        return false;
    }
    style.aspect_ratio = Some(image_size.width / image_size.height);
    let only_if_unresolved = !takes_a_side_from_the_image;

    // With a ratio, flex and grid layouts take an automatic minimum size from
    // it, and the image would stop shrinking to fit beside its siblings.
    if only_if_unresolved && is_auto(style.min_size.width) && is_auto(style.min_size.height) {
        style.min_size = Size {
            width: px(0.).into(),
            height: px(0.).into(),
        };
    }
    only_if_unresolved
}

/// Lays out an image element's node, over its loading or fallback element when
/// it shows one.
///
/// A ratio that is only for unresolved percentages needs a node with a child,
/// so the image gets a hidden one.
pub(crate) fn request_layout(
    style: Style,
    ratio_only_if_unresolved: bool,
    replacement: Option<LayoutId>,
    window: &mut Window,
    cx: &mut App,
) -> LayoutId {
    let child = replacement.or_else(|| ratio_only_if_unresolved.then(|| hidden_node(window, cx)));
    window.request_layout(style, child, cx)
}

fn hidden_node(window: &mut Window, cx: &mut App) -> LayoutId {
    // A key of its own, or the two nodes would contend for the image's and
    // neither would be reused from one frame to the next.
    let key = ElementId::Name(SharedString::new_static("gpui::image_ratio"));
    crate::fast::layout_key::push_layout_key(window, Some(&key));
    let style = Style {
        display: Display::None,
        ..Style::default()
    };
    let node = window.request_layout(style, None, cx);
    crate::fast::layout_key::pop_layout_key(window);
    node
}

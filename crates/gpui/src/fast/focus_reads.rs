//! What a draw read of the focus state, for the retained subtrees that depend
//! on it.

use crate::{App, FocusHandle, FocusId, Window};

/// The focused element's handle, without noting that the draw read the focus: the caller notes
/// the narrower read it makes.
pub(crate) fn focused_quietly(window: &Window, cx: &App) -> Option<FocusHandle> {
    window
        .focus
        .and_then(|id| FocusHandle::for_id(id, &cx.focus_handles))
}

/// Sets the focused element to `new` and returns the one focused before.
pub(crate) fn replace_focus(window: &mut Window, new: Option<FocusId>) -> Option<FocusId> {
    std::mem::replace(&mut window.focus, new)
}

/// Schedules the frame a change of focus from `previous` needs. A view
/// drawn again from last frame cannot draw differently for the focus, so
/// the subtrees that read the focus state of the two elements, or of
/// what contains them, are marked to be built again, and the views
/// around them are drawn around them. A read that named no element
/// builds every view.
pub(crate) fn focus_changed(window: &mut Window, previous: Option<FocusId>, cx: &mut App) {
    if !window.retained_state.view_retention
        || window.retained_state.focus_read_unnamed.get()
        || !window.invalidator.not_drawing()
    {
        window.refresh();
        return;
    }
    let tree = &window.rendered_frame.dispatch_tree;
    let mut affected = Vec::new();
    for id in [previous, window.focus].into_iter().flatten() {
        affected.push(id);
        affected.extend(tree.focus_path(id));
    }
    let readers = window.retained_state.focus_readers.borrow();
    let mut subtrees = Vec::new();
    for id in &affected {
        if let Some(found) = readers.get(id) {
            subtrees.extend(found.iter().cloned());
        }
    }
    drop(readers);
    for subtree in subtrees {
        if let Some(entity) = crate::fast::splice::view_entity(&subtree) {
            cx.notify(entity);
        }
        window.retained_state.dirty_subtrees.insert(subtree);
    }
    window.invalidator.set_dirty(true);
}

/// Notes that the focus state of `handle`, or of no handle in particular,
/// was read while drawing. See `Window::focus_changed`.
pub(crate) fn note(window: &Window, handle: Option<FocusId>) {
    if window.invalidator.not_drawing() {
        return;
    }
    match handle {
        None => window.retained_state.focus_read_unnamed.set(true),
        Some(handle) => {
            if let Some(subtree) = window.retained_state.subtree_stack.last() {
                window
                    .retained_state
                    .focus_readers
                    .borrow_mut()
                    .entry(handle)
                    .or_default()
                    .insert(subtree.clone());
            }
        }
    }
}

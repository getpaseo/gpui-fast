//! External OS file drag classification for input modality.

use crate::FileDropEvent;

/// Whether `event` carries a pointer position and should switch the window
/// back to mouse input modality before `dispatch_event` translates it into a
/// mouse move or mouse up.
///
/// `Exited` and `Ended` carry no pointer position and leave the current input
/// modality unchanged.
pub(crate) fn is_pointer_input(event: &FileDropEvent) -> bool {
    matches!(
        event,
        FileDropEvent::Entered { .. }
            | FileDropEvent::Pending { .. }
            | FileDropEvent::Submit { .. }
    )
}

//! Tests that external file drags restore pointer input modality and hover
//! checks after keyboard input, while drag exit and end preserve it.

use crate::{
    Context, ExternalPaths, FileDropEvent, InputEvent as _, InteractiveElement as _, IntoElement,
    KeyDownEvent, Keystroke, MouseButton, PlatformInput, Render, Styled as _, TestAppContext,
    Window, div, point, px,
};
use std::{cell::Cell, path::PathBuf, rc::Rc};

struct DropTarget {
    moves: Rc<Cell<usize>>,
    drops: Rc<Cell<usize>>,
    rendered_keyboard: Rc<Cell<bool>>,
}

impl Render for DropTarget {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.rendered_keyboard.set(window.last_input_was_keyboard());
        let moves = self.moves.clone();
        let drops = self.drops.clone();
        div()
            .w(px(200.))
            .h(px(200.))
            .on_mouse_move(move |_, _, _| {
                moves.set(moves.get() + 1);
            })
            .on_mouse_up(MouseButton::Left, move |_, _, _| {
                drops.set(drops.get() + 1);
            })
    }
}

fn key_down() -> PlatformInput {
    PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse("a").expect("valid keystroke"),
        is_held: false,
        prefer_character_input: false,
    })
}

fn external_paths() -> ExternalPaths {
    ExternalPaths([PathBuf::from("/tmp/example.png")].into_iter().collect())
}

#[gpui::test]
fn file_drag_enter_move_and_submit_restore_pointer_input_after_key_down(cx: &mut TestAppContext) {
    let moves = Rc::new(Cell::new(0));
    let drops = Rc::new(Cell::new(0));
    let rendered_keyboard = Rc::new(Cell::new(false));
    let (_, window) = cx.add_window_view(|_, _| DropTarget {
        moves: moves.clone(),
        drops: drops.clone(),
        rendered_keyboard: rendered_keyboard.clone(),
    });
    let inside = point(px(50.), px(50.));

    window.update(|window, cx| {
        window.draw(cx).clear(cx);

        window.dispatch_event(key_down(), cx);
        assert!(window.last_input_was_keyboard());

        window.draw(cx).clear(cx);
        assert!(rendered_keyboard.get());

        window.dispatch_event(
            FileDropEvent::Entered {
                position: inside,
                paths: external_paths(),
            }
            .to_platform_input(),
            cx,
        );
        assert!(
            !window.last_input_was_keyboard(),
            "FileDropEvent::Entered should switch input modality back to mouse"
        );
        assert_eq!(
            moves.get(),
            1,
            "hovered listener should receive Entered move"
        );
        assert_eq!(drops.get(), 0);

        window.draw(cx).clear(cx);
        assert!(
            !rendered_keyboard.get(),
            "modality change from Entered should invalidate readers"
        );

        window.dispatch_event(key_down(), cx);
        assert!(window.last_input_was_keyboard());

        window.dispatch_event(
            FileDropEvent::Pending {
                position: point(px(60.), px(60.)),
            }
            .to_platform_input(),
            cx,
        );
        assert!(
            !window.last_input_was_keyboard(),
            "FileDropEvent::Pending should switch input modality back to mouse"
        );
        assert_eq!(
            moves.get(),
            2,
            "hovered listener should receive Pending move"
        );
        assert_eq!(drops.get(), 0);

        window.dispatch_event(key_down(), cx);
        assert!(window.last_input_was_keyboard());

        window.dispatch_event(
            FileDropEvent::Submit {
                position: point(px(60.), px(60.)),
            }
            .to_platform_input(),
            cx,
        );
        assert!(
            !window.last_input_was_keyboard(),
            "FileDropEvent::Submit should switch input modality back to mouse"
        );
        assert_eq!(moves.get(), 2);
        assert_eq!(
            drops.get(),
            1,
            "hovered listener should receive Submit mouse-up"
        );
    });
}

#[gpui::test]
fn file_drag_exit_and_end_keep_keyboard_modality(cx: &mut TestAppContext) {
    let moves = Rc::new(Cell::new(0));
    let drops = Rc::new(Cell::new(0));
    let rendered_keyboard = Rc::new(Cell::new(false));
    let (_, window) = cx.add_window_view(|_, _| DropTarget {
        moves,
        drops,
        rendered_keyboard,
    });

    window.update(|window, cx| {
        window.draw(cx).clear(cx);

        window.dispatch_event(key_down(), cx);
        assert!(window.last_input_was_keyboard());

        window.dispatch_event(FileDropEvent::Exited.to_platform_input(), cx);
        assert!(
            window.last_input_was_keyboard(),
            "FileDropEvent::Exited must not switch away from keyboard modality"
        );

        window.dispatch_event(FileDropEvent::Ended.to_platform_input(), cx);
        assert!(
            window.last_input_was_keyboard(),
            "FileDropEvent::Ended must not switch away from keyboard modality"
        );
    });
}

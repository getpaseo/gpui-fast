//! A `list` whose rows are views of their own, kept by the view holding the
//! list: a row appended to it builds that row, not the rows already shown,
//! though the view holding the list renders again for it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::{
    AnyWindowHandle, AppContext as _, Context, Entity, FollowMode, IntoElement, ListAlignment,
    ListState, ParentElement as _, Render, Styled as _, TestAppContext, Window, WindowHandle, div,
    list, px,
};

/// The rows built, by row, in the order they were built.
type Built = Rc<RefCell<Vec<usize>>>;

struct Row {
    ix: usize,
    built: Built,
}

impl Render for Row {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.built.borrow_mut().push(self.ix);
        div()
            .w_full()
            .h(px(20. + (self.ix % 3) as f32 * 10.))
            .child(format!("Row {}", self.ix))
    }
}

/// A chat: a list of row views, laid out with a gap under every row but the
/// last, as a message list pads its rows, read from the count it has as it
/// renders.
struct Chat {
    state: ListState,
    rows: Rc<RefCell<HashMap<usize, Entity<Row>>>>,
    built: Built,
}

impl Render for Chat {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (rows, built) = (self.rows.clone(), self.built.clone());
        let count = self.state.item_count();
        div().size_full().child(
            list(self.state.clone(), move |ix, _, cx| {
                let row = rows
                    .borrow_mut()
                    .entry(ix)
                    .or_insert_with(|| {
                        let built = built.clone();
                        cx.new(|_| Row { ix, built })
                    })
                    .clone();
                div()
                    .w_full()
                    .when_last(ix + 1 == count)
                    .child(row)
                    .into_any_element()
            })
            .size_full(),
        )
    }
}

trait WhenLast {
    fn when_last(self, last: bool) -> Self;
}

impl WhenLast for crate::Div {
    fn when_last(self, last: bool) -> Self {
        if last { self.pb(px(8.)) } else { self.pb(px(16.)) }
    }
}

fn draw(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
}

fn chat(cx: &mut TestAppContext, count: usize, follow: bool) -> (WindowHandle<Chat>, Built) {
    let built = Built::default();
    let state = ListState::new(count, ListAlignment::Top, px(0.));
    if follow {
        state.set_follow_mode(FollowMode::Tail);
    }
    let log = built.clone();
    let window = cx.add_window(move |_, _| Chat {
        state,
        rows: Rc::default(),
        built: log,
    });
    for _ in 0..3 {
        draw(cx, window.into());
    }
    built.borrow_mut().clear();
    (window, built)
}

/// Appends a row as a message list does: the new row and the one before it,
/// whose gap changed, are measured again, and the chat renders again.
fn append(cx: &mut TestAppContext, window: WindowHandle<Chat>) {
    window
        .update(cx, |chat, _, cx| {
            let count = chat.state.item_count();
            chat.state.splice(count..count, 1);
            chat.state.remeasure_items(count..count + 1);
            if count > 0 {
                chat.state.remeasure_items(count - 1..count);
            }
            cx.notify();
        })
        .unwrap();
    draw(cx, window.into());
}

fn taken(built: &Built) -> Vec<usize> {
    std::mem::take(&mut *built.borrow_mut())
}

#[crate::test]
fn a_row_appended_to_a_short_list_builds_that_row(cx: &mut TestAppContext) {
    for follow in [false, true] {
        let (window, built) = chat(cx, 3, follow);
        append(cx, window);
        assert_eq!(taken(&built), vec![3], "follow {follow}");
        append(cx, window);
        assert_eq!(taken(&built), vec![4], "follow {follow}");
    }
}

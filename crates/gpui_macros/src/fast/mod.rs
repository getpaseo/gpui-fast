//! gpui-fast's additions to `gpui_macros`, one file per topic.
//!
//! `test.rs` is `src/test.rs` with the `render` argument of `#[gpui::test]`; `gpui_macros.rs`
//! reaches it through a `#[path]` redirect, so `src/test.rs` stays upstream's.

pub(crate) mod facade_paths;

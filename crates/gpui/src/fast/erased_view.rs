//! A view with its type forgotten, so that `#[derive(IntoElement)]` components share one copy of
//! the framework's layout, prepaint and paint code.

use std::{any::type_name, cell::Cell, rc::Rc};

use crate::{
    AnyElement, App, Empty, EntityId, IntoElement, View, ViewElement, Window,
    arena::{Arena, ArenaBox, ArenaElement},
    view::render_view,
};

/// A view with its type forgotten: its identity and how to render it.
///
/// Every element type gets its own copy of the framework's layout, prepaint and paint code, and
/// `ViewElement<V>` is a distinct type for each `V`: about 11 KB of machine code per component in an
/// optimized build, which a component library pays a hundred times over. `#[derive(IntoElement)]`
/// builds a `ViewElement<ErasedView>` instead, so stateless components share one copy.
///
/// The view itself waits in the element arena, where the element that holds it is about to be put
/// as well, so forgetting its type costs no heap allocation. Like an [`AnyElement`], it is then good
/// for the frame it was made in and no longer.
#[doc(hidden)]
pub struct ErasedView {
    entity_id: Option<EntityId>,
    view: ArenaBox<dyn RenderErased>,
}

/// Renders the view it holds, once.
trait RenderErased {
    fn render(&mut self, window: &mut Window, cx: &mut App) -> AnyElement;
}

struct Held<V>(Option<V>);

impl<V: View> RenderErased for Held<V> {
    fn render(&mut self, window: &mut Window, cx: &mut App) -> AnyElement {
        match self.0.take() {
            Some(view) => render_view(view, window, cx),
            None => Empty.into_any_element(),
        }
    }
}

impl View for ErasedView {
    fn entity_id(&self) -> Option<EntityId> {
        self.entity_id
    }

    #[inline]
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.view.render(window, cx)
    }
}

impl ViewElement<ErasedView> {
    /// Wrap a [`View`] as an element whose type doesn't name the view's.
    ///
    /// The view keeps its identity, its source location and (with the profiler) its type name,
    /// and its render still passes through the hot-reload boundary of its own type.
    #[track_caller]
    pub fn erased<V: View>(view: V) -> Self {
        unsafe fn drop_held<V>(ptr: *mut u8) {
            unsafe { std::ptr::drop_in_place(ptr.cast::<Held<V>>()) };
        }

        let entity_id = view.entity_id();
        // What is compiled for each `V` is this write and `Held<V>`'s two functions; the arena's
        // own work is one shared call.
        let (ptr, valid) =
            alloc_in_element_arena(std::alloc::Layout::new::<Held<V>>(), drop_held::<V>);
        let held = ptr.cast::<Held<V>>();
        // SAFETY: `ptr` was allocated for a `Held<V>` just now and nothing has run since; it is
        // written here, and `drop_held::<V>` is how the arena drops it.
        let view = unsafe {
            held.write(Held(Some(view)));
            ArenaBox::from_raw(held as *mut dyn RenderErased, valid)
        };
        Self::with_type_name(ErasedView { entity_id, view }, type_name::<V>())
    }
}

#[inline(never)]
fn alloc_in_element_arena(
    layout: std::alloc::Layout,
    drop: unsafe fn(*mut u8),
) -> (*mut u8, Rc<Cell<bool>>) {
    // SAFETY: the one caller, `ViewElement::erased`, writes the value as soon as this returns
    crate::window::with_element_arena(|arena| unsafe { arena.alloc_layout(layout, drop) })
}

impl Arena {
    /// [`Arena::alloc`] with the allocating compiled once for every type: `alloc` is inlined into
    /// its caller, which is right for the few element types but is a copy of the bump, the chunk
    /// growth and the bookkeeping for each of a caller's types. Here the caller names the layout and
    /// how to drop the value, and gets the place to write it.
    ///
    /// # Safety
    ///
    /// The caller writes a value of the type `drop` drops, with `layout`, to the returned pointer
    /// before anything can clear the arena (so: at once, without running other code).
    #[inline(never)]
    pub(crate) unsafe fn alloc_layout(
        &mut self,
        layout: std::alloc::Layout,
        drop: unsafe fn(*mut u8),
    ) -> (*mut u8, Rc<Cell<bool>>) {
        let current_chunk = &mut self.chunks[self.current_chunk_index];
        let ptr = if let Some(ptr) = current_chunk.allocate(layout) {
            ptr.as_ptr()
        } else {
            self.allocate_next_chunk(layout)
        };
        self.elements.push(ArenaElement { value: ptr, drop });
        (ptr, self.valid.clone())
    }
}

impl<T: ?Sized> ArenaBox<T> {
    /// The box for a value written where [`Arena::alloc_layout`] said to.
    ///
    /// # Safety
    ///
    /// `ptr` and `valid` come from one `alloc_layout` call, and `ptr` holds the initialized value.
    pub(crate) unsafe fn from_raw(ptr: *mut T, valid: Rc<Cell<bool>>) -> Self {
        ArenaBox { ptr, valid }
    }
}

//! Which windows each entity's notifications invalidate, kept up to date
//! after every draw by touching only the entities a window started or
//! stopped drawing.

use collections::FxHashSet;
use smallvec::SmallVec;

use crate::{App, EntityId, WindowId, WindowInvalidator};

/// The windows an entity's notifications invalidate. Nearly every entity is
/// drawn in one window, so this is a short list rather than a map, which
/// would be an allocation for each entity.
#[derive(Clone, Default)]
pub(crate) struct WindowInvalidators(SmallVec<[(WindowId, WindowInvalidator); 1]>);

impl WindowInvalidators {
    pub(crate) fn insert(&mut self, window: WindowId, invalidator: WindowInvalidator) {
        match self.0.iter_mut().find(|(id, _)| *id == window) {
            Some((_, existing)) => *existing = invalidator,
            None => self.0.push((window, invalidator)),
        }
    }

    pub(crate) fn remove(&mut self, window: &WindowId) -> Option<WindowInvalidator> {
        let index = self.0.iter().position(|(id, _)| id == window)?;
        Some(self.0.remove(index).1)
    }

    #[cfg(test)]
    pub(crate) fn get(&self, window: &WindowId) -> Option<&WindowInvalidator> {
        self.0
            .iter()
            .find(|(id, _)| id == window)
            .map(|(_, invalidator)| invalidator)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&WindowId, &WindowInvalidator)> {
        self.0.iter().map(|(id, invalidator)| (id, invalidator))
    }
}

/// The invalidator updates of [`App::record_entities_accessed`]: `tracked_entities`
/// is what the window tracked before, `entities` what it drew now.
///
/// Upstream removed the window's invalidator from every entity it tracked
/// before, then inserted it again for every entity it drew: four map
/// operations and a reference count round trip per entity, every frame,
/// though most frames draw the entities the last one did. A window's
/// invalidator never changes and an entity's entry for the window exists
/// exactly while the window tracks it (only this function, the release of
/// the entity and the window's removal change either), so only entities that
/// left the set lose it, and only those that entered gain it. Each entity
/// drawn still makes the window its current window, as upstream's loop did.
pub(crate) fn update_invalidators(
    cx: &mut App,
    window_id: crate::WindowId,
    invalidator: WindowInvalidator,
    entities: &FxHashSet<EntityId>,
    tracked_entities: &FxHashSet<EntityId>,
) {
    for entity in tracked_entities.iter() {
        if !entities.contains(entity)
            && let Some(windows) = cx.window_invalidators_by_entity.get_mut(entity)
        {
            windows.remove(&window_id);
        }
    }
    for entity in entities.iter() {
        if !tracked_entities.contains(entity) {
            cx.window_invalidators_by_entity
                .entry(*entity)
                .or_default()
                .insert(window_id, invalidator.clone());
        }
        cx.current_window_by_entity.insert(*entity, window_id);
    }
}

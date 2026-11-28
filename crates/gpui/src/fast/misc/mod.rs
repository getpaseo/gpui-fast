//! Small fixes to upstream behavior, each too small for a topic of its own.
//! One file per scenario.

pub(crate) mod active_status;
#[cfg(feature = "profiler")]
pub(crate) mod debug_overlay;
pub(crate) mod platform_defaults;
#[cfg(test)]
pub(crate) mod primitive_fields;
pub(crate) mod surface_texture;
pub(crate) mod system_power;
pub(crate) mod touch_fling;
pub(crate) mod window_control_hit_test;
pub(crate) mod window_map;
pub(crate) mod window_removed;

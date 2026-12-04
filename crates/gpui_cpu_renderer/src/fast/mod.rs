//! What gpui-fast adds to the CPU renderer: drawing faster without changing a
//! pixel of the output. One file per topic.

pub(crate) mod bands;
pub(crate) mod crop;
pub(crate) mod fingerprint;
pub(crate) mod interior;
pub(crate) mod spans;

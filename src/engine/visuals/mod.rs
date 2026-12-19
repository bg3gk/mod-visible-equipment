mod access;
pub(crate) mod actor;
mod effects;
mod joints;
pub(crate) mod props;
pub(in crate::engine) mod slots;
mod targets;
pub(crate) use targets::{PlacementTarget, VisibilityTarget};
pub(crate) mod weapons;
pub(crate) use effects::EffectState;
pub(super) use effects::{EffectLease, EffectTarget};
#[cfg(feature = "fx-trace")]
pub(crate) use effects::{EffectSample, Publication};

//! Narrow bindings for the supported Windows x64 game clients.
//!
//! Use `World` and pointers obtained from it only in the current client
//! callback. Components move when an entity changes storage. Persist handles
//! and resource identities, never a reference into game-owned memory.
#![allow(unsafe_code)]

pub(crate) mod belt;
mod builds;
use builds as abi;
mod client;
pub(crate) use client::{
    ActorSample, DrawState, EquipmentTypes, Event, RowClaims, SlotPublication, SlotVisual, Step,
    Types, VisibilityEntry, VisibilityRows, register as register_client,
};
mod discovery;
mod ecs;
mod fields;
mod hooks;
pub(crate) mod inventory;
mod layouts;
pub(crate) mod render;
pub(crate) mod ui;
mod visuals;
use visuals::{EffectLease, EffectTarget};
#[cfg(feature = "fx-trace")]
pub(crate) use visuals::{EffectSample, Publication};
pub(crate) use visuals::{PlacementTarget, VisibilityTarget, actor, props, weapons};
mod memory;
pub(crate) mod plugin;
pub(crate) mod profile;
mod requests;
pub(crate) mod resources;
pub(crate) use resources::verified_timeline;
mod session;

use abi::{at, base, build};

pub(crate) fn renderer() -> &'static str {
    build().renderer
}
pub(crate) use ecs::World;
use ecs::watch::Events;
use layouts::*;
pub(crate) use layouts::{Bounds, Pose, Transform};
use memory::writable;
use memory::{field, read};

pub type Handle = u64;
type Id = u16;
const INVALID_ID: Id = u16::MAX;
const NULL_HANDLE: Handle = 0xffc0_0000_0000_0000;

pub const fn valid(h: Handle) -> bool {
    h != 0 && h != NULL_HANDLE && h != Handle::MAX
}

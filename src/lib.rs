//! GateKit client package for the two verified Windows x64 game builds.
#![deny(unsafe_code)]
mod api;
mod engine;
mod equipment;
mod host;
mod occlusion;
mod profile;
mod runtime;
mod settings;
mod speech;
mod ui;
mod visibility;

use engine::render::{clip, geometry};
use profile::log;

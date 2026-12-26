// SPDX-License-Identifier: MIT
//! Logic without UI, with its tests beside it.
//!
//! The mixer's document (`Document`, `Op`, checks), its rules and its filter arithmetic are
//! not written again here: `ogm_mixer_model` has the plugin's own (`model`, `rules`, `dsp`).
//! For the actions, `ogm_protocol::actions` has `propose`, `check` and the rest.

pub mod autoeq;
pub mod balance;
pub mod eq;
pub mod mixer;
pub mod mixer_sync;

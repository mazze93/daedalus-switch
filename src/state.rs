// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! `state.json`: what daedalus believes is true right now. Written atomically, mode 600.
//!
//! This is a claim, not a fact. `daedalus status` re-verifies an `Active` claim against
//! the machine before repeating it.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::system::System;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase", deny_unknown_fields)]
pub enum State {
    /// Never switched, or the state file does not exist.
    Idle,
    /// Every guard verified. `degraded` lists comfort steps that did not complete.
    Active { context: String, since: u64, degraded: Vec<String> },
    /// A guard failed, or the user sealed. Identity material was dropped; no context is
    /// trusted until the next successful switch.
    Sealed { context: Option<String>, since: u64, step: String, reason: String },
}

impl State {
    /// The context whose leave-steps should run on the next switch. A sealed machine has
    /// no trusted origin, so it has none.
    pub fn active(&self) -> Option<&str> {
        match self {
            State::Active { context, .. } => Some(context),
            State::Idle | State::Sealed { .. } => None,
        }
    }
}

pub fn load(sys: &mut dyn System, path: &Path) -> Result<State> {
    match sys.read_file(path).map_err(|e| Error::io(path, e))? {
        None => Ok(State::Idle),
        // Refuse to guess: a corrupt state file is reported, never silently reset.
        Some(text) => serde_json::from_str(&text).map_err(|e| {
            Error::State(format!("{} is unreadable ({e}); inspect it, then delete it to reset", path.display()))
        }),
    }
}

pub fn save(sys: &mut dyn System, path: &Path, state: &State) -> Result<()> {
    let text = serde_json::to_string_pretty(state).expect("state always serializes") + "\n";
    sys.write_file(path, &text, 0o600).map_err(|e| Error::io(path, e))
}

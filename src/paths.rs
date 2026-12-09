// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! Where things live. Everything daedalus writes is under one private root, which is
//! deliberately *not* `~/.daedalus` (that path belongs to the cert-audit-renewal install).
//!
//! Resolution order: `$DAEDALUS_HOME`, then `$XDG_CONFIG_HOME/daedalus-switch`,
//! then `~/.config/daedalus-switch`.

use std::path::PathBuf;

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub root: PathBuf,
    pub home: PathBuf,
}

impl Layout {
    pub fn from_env() -> Result<Layout> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| Error::Usage("HOME is not set to an absolute path".into()))?;
        let root = if let Some(explicit) = std::env::var_os("DAEDALUS_HOME") {
            PathBuf::from(explicit)
        } else if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            PathBuf::from(xdg).join("daedalus-switch")
        } else {
            home.join(".config").join("daedalus-switch")
        };
        if !root.is_absolute() {
            return Err(Error::Usage(format!("config root {} must be an absolute path", root.display())));
        }
        Ok(Layout { root, home })
    }

    pub fn contexts_dir(&self) -> PathBuf {
        self.root.join("contexts")
    }

    pub fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }

    pub fn journal_file(&self) -> PathBuf {
        self.root.join("journal.jsonl")
    }

    /// Sourced by the user's shell rc; holds `DAEDALUS_CONTEXT` and the context's env.
    pub fn env_file(&self) -> PathBuf {
        self.root.join("active.env")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.root.join(".lock")
    }

    /// Expand a leading `~/`. Config validation guarantees every path is either
    /// `~/…` or absolute, so nothing else needs handling.
    pub fn expand(&self, raw: &str) -> PathBuf {
        match raw.strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None => PathBuf::from(raw),
        }
    }
}

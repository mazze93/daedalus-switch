// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! One error type for everything that stops a command before it can do its job.
//!
//! Step failures during a switch are *not* errors: they are outcomes, recorded in the
//! engine's report. This type is for "could not even start".

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum Error {
    Io { path: PathBuf, source: io::Error },
    Invalid(Vec<String>),
    UnknownContext { name: String, available: Vec<String> },
    State(String),
    Journal(String),
    Usage(String),
    Busy,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn io(path: &Path, source: io::Error) -> Error {
        Error::Io { path: path.to_path_buf(), source }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Invalid(problems) => {
                write!(f, "configuration is invalid:")?;
                for problem in problems {
                    write!(f, "\n  - {problem}")?;
                }
                Ok(())
            }
            Error::UnknownContext { name, available } => {
                write!(f, "no context named {name:?}; available: {}", available.join(", "))
            }
            Error::State(message) => write!(f, "state file: {message}"),
            Error::Journal(message) => write!(f, "journal: {message}"),
            Error::Usage(message) => write!(f, "{message}"),
            Error::Busy => write!(f, "another `daedalus switch` or `seal` is running"),
        }
    }
}

impl std::error::Error for Error {}

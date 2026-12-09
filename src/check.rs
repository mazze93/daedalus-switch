// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! `daedalus check`: a read-only audit of everything daedalus is responsible for.
//! It inspects files directly and never runs a command.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::config::Catalog;
use crate::error::Error;
use crate::journal;
use crate::paths::Layout;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub text: String,
}

pub fn run(layout: &Layout) -> Vec<Finding> {
    let mut findings = Vec::new();
    private_dir(&mut findings, &layout.root, "config directory");
    private_dir(&mut findings, &layout.contexts_dir(), "contexts directory");

    match Catalog::load(layout) {
        Ok(catalog) => {
            findings.push(pass(format!("{} context(s) parse and validate", catalog.len())));
            for ctx in catalog.iter() {
                private_file(&mut findings, &layout.contexts_dir().join(format!("{}.toml", ctx.name)));
                if !ctx.network.require_tunnel {
                    findings
                        .push(warn(format!("{}: require_tunnel = false, so its network is not verified", ctx.name)));
                }
                match &ctx.agent.touch_key {
                    None => findings.push(warn(format!(
                        "{}: agent.policy = allow, so any process as this user, agents included, can wear it",
                        ctx.name
                    ))),
                    Some(key) => touch_key(&mut findings, &ctx.name, &layout.expand(key)),
                }
                for key in ctx.ssh.iter().flat_map(|ssh| &ssh.keys) {
                    let path = layout.expand(key);
                    match fs::metadata(&path) {
                        Ok(meta) if meta.permissions().mode() & 0o077 == 0 => {
                            findings.push(pass(format!("{}: ssh key {} is private", ctx.name, path.display())));
                        }
                        Ok(meta) => findings.push(fail(format!(
                            "{}: ssh key {} is readable by others (mode {:o}); chmod 600 it",
                            ctx.name,
                            path.display(),
                            meta.permissions().mode() & 0o777
                        ))),
                        Err(_) => {
                            findings.push(fail(format!("{}: ssh key {} does not exist", ctx.name, path.display())))
                        }
                    }
                }
            }
        }
        Err(Error::Invalid(problems)) => findings.extend(problems.into_iter().map(fail)),
        Err(err) => findings.push(fail(err.to_string())),
    }

    let journal_path = layout.journal_file();
    match fs::read_to_string(&journal_path) {
        Ok(text) => {
            match journal::verify(&text) {
                Ok(summary) => findings.push(pass(format!(
                    "journal: {} record(s), chain intact, head {}",
                    summary.records,
                    &summary.head[..16]
                ))),
                Err(problem) => findings.push(fail(format!("journal: {problem}"))),
            }
            private_file(&mut findings, &journal_path);
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => findings.push(warn("journal: no records yet".into())),
        Err(err) => findings.push(fail(format!("journal: {err}"))),
    }

    private_file(&mut findings, &layout.state_file());
    private_file(&mut findings, &layout.env_file());
    findings
}

fn private_dir(findings: &mut Vec<Finding>, path: &Path, label: &str) {
    match fs::metadata(path) {
        Ok(meta) if !meta.is_dir() => findings.push(fail(format!("{label} {} is not a directory", path.display()))),
        Ok(meta) if meta.permissions().mode() & 0o077 != 0 => findings.push(fail(format!(
            "{label} {} is open to others (mode {:o}); chmod 700 it",
            path.display(),
            meta.permissions().mode() & 0o777
        ))),
        Ok(_) => findings.push(pass(format!("{label} {} is private", path.display()))),
        Err(_) => findings.push(fail(format!("{label} {} is missing; run `daedalus init`", path.display()))),
    }
}

/// The same test `engine::prove` applies before signing, done here without signing.
fn touch_key(findings: &mut Vec<Finding>, context: &str, key: &Path) {
    let public = format!("{}.pub", key.display());
    match fs::read_to_string(&public) {
        Ok(text) if text.split_whitespace().next().is_some_and(|kind| kind.starts_with("sk-")) => {
            findings.push(pass(format!("{context}: touch key {} is a hardware (sk-) key", key.display())))
        }
        Ok(_) => findings.push(fail(format!(
            "{context}: touch key {} is not an sk- key; its admission will always refuse",
            key.display()
        ))),
        Err(_) => findings.push(fail(format!("{context}: touch key {public} does not exist"))),
    }
    if !key.exists() {
        findings.push(fail(format!("{context}: touch key handle {} does not exist", key.display())));
    }
}

/// Missing files are fine here (state and env appear after the first switch).
fn private_file(findings: &mut Vec<Finding>, path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            findings.push(fail(format!("{} is readable by others (mode {mode:o}); chmod 600 it", path.display())));
        }
    }
}

fn pass(text: String) -> Finding {
    Finding { level: Level::Pass, text }
}

fn warn(text: String) -> Finding {
    Finding { level: Level::Warn, text }
}

fn fail(text: String) -> Finding {
    Finding { level: Level::Fail, text }
}

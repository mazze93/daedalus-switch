// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! Append-only, hash-chained journal (`journal.jsonl`).
//!
//! Each record carries the hash of the one before it, so editing or deleting any record
//! breaks every hash after it. What a chain cannot show on its own is truncation of the
//! *end*; `daedalus check` prints the head hash so it can be anchored somewhere else
//! (a note, a commit) if that matters.
//!
//! Records hold event names, context names and step ids. Never argv, never command
//! output, never env values: the journal is evidence of *what happened*, not a second
//! copy of the identity details it exists to keep apart.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use std::path::PathBuf;

use crate::system::System;

pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub seq: u64,
    pub ts: u64,
    pub event: String,
    #[serde(default)]
    pub context: Option<String>,
    pub detail: String,
    pub prev: String,
    pub hash: String,
}

impl Record {
    /// Length-prefixed fields, so no choice of field contents can collide two records.
    fn compute_hash(&self) -> String {
        let mut hasher = Sha256::new();
        let fields = [
            self.seq.to_string(),
            self.ts.to_string(),
            self.event.clone(),
            self.context.clone().unwrap_or_default(),
            self.detail.clone(),
            self.prev.clone(),
        ];
        for field in &fields {
            hasher.update((field.len() as u64).to_le_bytes());
            hasher.update(field.as_bytes());
        }
        hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

pub struct Journal {
    path: PathBuf,
    next_seq: u64,
    prev: String,
    /// Append failures are collected, not fatal mid-switch; the caller reports them.
    pub errors: Vec<String>,
}

impl Journal {
    pub fn open(sys: &mut dyn System, path: PathBuf) -> Result<Journal, String> {
        let text =
            sys.read_file(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?.unwrap_or_default();
        let (next_seq, prev) = match text.lines().rev().find(|line| !line.trim().is_empty()) {
            None => (0, GENESIS.to_string()),
            Some(line) => {
                let last: Record = serde_json::from_str(line)
                    .map_err(|e| format!("last record of {} is unreadable: {e}", path.display()))?;
                (last.seq + 1, last.hash)
            }
        };
        Ok(Journal { path, next_seq, prev, errors: Vec::new() })
    }

    pub fn record(&mut self, sys: &mut dyn System, event: &str, context: Option<&str>, detail: &str) {
        let mut record = Record {
            seq: self.next_seq,
            ts: sys.now(),
            event: event.to_string(),
            context: context.map(str::to_string),
            detail: detail.to_string(),
            prev: self.prev.clone(),
            hash: String::new(),
        };
        record.hash = record.compute_hash();
        let line = serde_json::to_string(&record).expect("a record always serializes") + "\n";
        match sys.append_file(&self.path, &line, 0o600) {
            Ok(()) => {
                self.prev = record.hash;
                self.next_seq += 1;
            }
            Err(err) => self.errors.push(format!("could not append {event}: {err}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub records: u64,
    pub head: String,
}

pub fn verify(text: &str) -> Result<Summary, String> {
    let mut prev = GENESIS.to_string();
    let mut expected = 0u64;
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let at = index + 1;
        let record: Record = serde_json::from_str(line).map_err(|e| format!("line {at}: unreadable record ({e})"))?;
        if record.seq != expected {
            return Err(format!(
                "line {at}: sequence {} where {expected} was expected (records removed or reordered)",
                record.seq
            ));
        }
        if record.prev != prev {
            return Err(format!("line {at}: does not follow the previous record (chain broken)"));
        }
        if record.compute_hash() != record.hash {
            return Err(format!("line {at}: contents do not match their hash (record altered)"));
        }
        prev = record.hash;
        expected += 1;
    }
    Ok(Summary { records: expected, head: prev })
}

pub fn parse(text: &str) -> Vec<Record> {
    text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

/// `YYYY-MM-DD HH:MM:SSZ` without a date library (Howard Hinnant's civil-from-days).
pub fn format_utc(ts: u64) -> String {
    let days = (ts / 86_400) as i64;
    let secs = ts % 86_400;
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z", secs / 3600, secs / 60 % 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::fake::Fake;

    fn journal_text(events: &[&str]) -> String {
        let mut sys = Fake::new();
        let path = PathBuf::from("/cfg/journal.jsonl");
        let mut journal = Journal::open(&mut sys, path.clone()).unwrap();
        for event in events {
            journal.record(&mut sys, event, Some("work"), "step=network");
        }
        sys.files[&path].clone()
    }

    #[test]
    fn intact_chain_verifies_and_reopens_where_it_left_off() {
        let text = journal_text(&["A", "B", "C"]);
        let summary = verify(&text).unwrap();
        assert_eq!(summary.records, 3);

        let mut sys = Fake::new();
        let path = PathBuf::from("/j");
        sys.files.insert(path.clone(), text);
        let mut journal = Journal::open(&mut sys, path.clone()).unwrap();
        journal.record(&mut sys, "D", None, "");
        assert_eq!(verify(&sys.files[&path]).unwrap().records, 4);
    }

    #[test]
    fn edits_and_deletions_are_detected() {
        let text = journal_text(&["A", "B", "C"]);
        let edited = text.replacen("step=network", "step=browser", 1);
        assert!(verify(&edited).unwrap_err().contains("altered"));

        let lines: Vec<&str> = text.lines().collect();
        let deleted = format!("{}\n{}\n", lines[0], lines[2]);
        assert!(verify(&deleted).unwrap_err().contains("sequence"));
    }

    #[test]
    fn utc_formatting() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14 22:13:20Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00Z");
    }
}

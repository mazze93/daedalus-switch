// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! The machine, as seen by daedalus: run a program, read/write a file, tell the time, wait.
//!
//! Every side effect of a switch goes through this trait. `Host` is the real Mac;
//! `fake::Fake` (tests) records calls and answers from a script, which is what lets the
//! engine's safety properties be tested without touching a VPN.

use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    /// `None` when the process was killed by a signal or by our timeout.
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    pub fn combined(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }

    pub fn describe_status(&self) -> String {
        match self.status {
            Some(code) => format!("exited {code}"),
            None => "was killed (signal or timeout)".into(),
        }
    }
}

pub trait System {
    fn exec(&mut self, argv: &[String]) -> io::Result<Output>;
    /// As `exec`, with `input` on stdin instead of the terminal.
    fn exec_input(&mut self, argv: &[String], input: &[u8]) -> io::Result<Output>;
    fn read_file(&mut self, path: &Path) -> io::Result<Option<String>>;
    /// Atomic replace: readers see the old file or the new one, never half of either.
    fn write_file(&mut self, path: &Path, contents: &str, mode: u32) -> io::Result<()>;
    fn append_file(&mut self, path: &Path, contents: &str, mode: u32) -> io::Result<()>;
    /// Seconds since the Unix epoch.
    fn now(&mut self) -> u64;
    fn pause(&mut self, duration: Duration);
}

pub struct Host {
    timeout: Duration,
}

impl Host {
    pub fn new(timeout: Duration) -> Host {
        Host { timeout }
    }
}

impl System for Host {
    fn exec(&mut self, argv: &[String]) -> io::Result<Output> {
        // stdin is inherited so ssh-add can ask for a passphrase on the terminal.
        self.spawn(argv, None)
    }

    fn exec_input(&mut self, argv: &[String], input: &[u8]) -> io::Result<Output> {
        self.spawn(argv, Some(input.to_vec()))
    }

    fn read_file(&mut self, path: &Path) -> io::Result<Option<String>> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn write_file(&mut self, path: &Path, contents: &str, mode: u32) -> io::Result<()> {
        let dir = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tmp = dir.join(format!(".{name}.daedalus-{}", std::process::id()));
        let _ = fs::remove_file(&tmp);
        let written = (|| {
            let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
            file.write_all(contents.as_bytes())?;
            file.sync_all()?;
            // The umask may have narrowed `mode`; set it exactly.
            fs::set_permissions(&tmp, Permissions::from_mode(mode))?;
            fs::rename(&tmp, path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written
    }

    fn append_file(&mut self, path: &Path, contents: &str, mode: u32) -> io::Result<()> {
        let mut file = OpenOptions::new().append(true).create(true).mode(mode).open(path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_data()?;
        fs::set_permissions(path, Permissions::from_mode(mode))
    }

    fn now(&mut self) -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
    }

    fn pause(&mut self, duration: Duration) {
        thread::sleep(duration);
    }
}

impl Host {
    fn spawn(&self, argv: &[String], input: Option<Vec<u8>>) -> io::Result<Output> {
        let (program, args) =
            argv.split_first().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty argv"))?;
        let stdin = if input.is_some() { Stdio::piped() } else { Stdio::inherit() };
        let mut child =
            Command::new(program).args(args).stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        // Fed from a thread and closed when done, so a child that reads slowly cannot
        // deadlock against us draining its output.
        let feeder = match (child.stdin.take(), input) {
            (Some(mut pipe), Some(bytes)) => Some(thread::spawn(move || {
                let _ = pipe.write_all(&bytes);
            })),
            _ => None,
        };
        let stdout = child.stdout.take().map(|pipe| thread::spawn(move || drain(pipe)));
        let stderr = child.stderr.take().map(|pipe| thread::spawn(move || drain(pipe)));

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status.code();
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            thread::sleep(Duration::from_millis(25));
        };
        let collect =
            |handle: Option<thread::JoinHandle<String>>| handle.and_then(|h| h.join().ok()).unwrap_or_default();
        if let Some(feeder) = feeder {
            let _ = feeder.join();
        }
        Ok(Output { status, stdout: collect(stdout), stderr: collect(stderr) })
    }
}

fn drain(mut pipe: impl Read) -> String {
    let mut bytes = Vec::new();
    let _ = pipe.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
pub mod fake {
    use std::collections::{BTreeMap, VecDeque};
    use std::path::PathBuf;

    use super::*;

    /// Unscripted commands succeed with empty output. Scripted commands answer from a
    /// queue; the last answer repeats once the queue is down to one.
    #[derive(Default)]
    pub struct Fake {
        pub calls: Vec<Vec<String>>,
        /// stdin given to each `exec_input` call, by index into `calls`.
        pub inputs: BTreeMap<usize, Vec<u8>>,
        pub files: BTreeMap<PathBuf, String>,
        pub pauses: u32,
        pub clock: u64,
        script: Vec<(Vec<String>, VecDeque<Output>)>,
    }

    impl Fake {
        pub fn new() -> Fake {
            Fake { clock: 1_700_000_000, ..Fake::default() }
        }

        pub fn on(&mut self, argv: &[&str], status: i32, stdout: &str) -> &mut Fake {
            let key: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
            let answer = Output { status: Some(status), stdout: stdout.into(), stderr: String::new() };
            match self.script.iter_mut().find(|(k, _)| *k == key) {
                Some((_, queue)) => queue.push_back(answer),
                None => self.script.push((key, VecDeque::from([answer]))),
            }
            self
        }

        pub fn ran(&self, argv: &[&str]) -> bool {
            self.calls.iter().any(|call| call.iter().map(String::as_str).eq(argv.iter().copied()))
        }

        pub fn position(&self, argv: &[&str]) -> Option<usize> {
            self.calls.iter().position(|call| call.iter().map(String::as_str).eq(argv.iter().copied()))
        }

        pub fn ran_program(&self, program: &str) -> bool {
            self.calls.iter().any(|call| call[0] == program)
        }
    }

    impl System for Fake {
        fn exec(&mut self, argv: &[String]) -> io::Result<Output> {
            self.calls.push(argv.to_vec());
            let answer = self.script.iter_mut().find(|(k, _)| k.as_slice() == argv).map(|(_, queue)| {
                if queue.len() > 1 { queue.pop_front().expect("non-empty") } else { queue[0].clone() }
            });
            Ok(answer.unwrap_or(Output { status: Some(0), ..Output::default() }))
        }

        fn exec_input(&mut self, argv: &[String], input: &[u8]) -> io::Result<Output> {
            self.inputs.insert(self.calls.len(), input.to_vec());
            self.exec(argv)
        }

        fn read_file(&mut self, path: &Path) -> io::Result<Option<String>> {
            Ok(self.files.get(path).cloned())
        }

        fn write_file(&mut self, path: &Path, contents: &str, _mode: u32) -> io::Result<()> {
            self.files.insert(path.to_path_buf(), contents.to_string());
            Ok(())
        }

        fn append_file(&mut self, path: &Path, contents: &str, _mode: u32) -> io::Result<()> {
            self.files.entry(path.to_path_buf()).or_default().push_str(contents);
            Ok(())
        }

        fn now(&mut self) -> u64 {
            self.clock += 1;
            self.clock
        }

        fn pause(&mut self, _duration: Duration) {
            self.pauses += 1;
        }
    }
}

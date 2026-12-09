// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! The only place a plan becomes effects.
//!
//! Rules, in full:
//! - Steps run in plan order. Within a step, effects run in order and stop at the first
//!   failure; then every check must hold, retried up to `attempts` times.
//! - A failed **comfort** step is recorded as degraded and the switch continues.
//! - A failed **guard** step seals: the ssh agent is emptied, and every later step is
//!   skipped. The engine never "rolls back" to the previous identity — half-restoring
//!   an identity is how two of them end up live at once.
//! - Every step outcome is journaled, before the next step starts.

use std::time::Duration;

use crate::journal::Journal;
use crate::plan::{Admission, Check, Effect, Plan, Step, StepId, Tier, shell_line};
use crate::system::System;
use crate::wire;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Effect,
    Check,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    Done,
    Degraded(Failure),
    Failed(Failure),
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Degraded,
    Sealed { step: StepId, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub steps: Vec<(StepId, StepOutcome)>,
    pub verdict: Verdict,
}

impl Report {
    pub fn degraded_steps(&self) -> Vec<String> {
        self.steps
            .iter()
            .filter(|(_, outcome)| matches!(outcome, StepOutcome::Degraded(_)))
            .map(|(id, _)| id.as_str().to_string())
            .collect()
    }
}

pub enum Progress<'a> {
    Started(&'a Step),
    Finished(&'a Step, &'a StepOutcome),
}

pub fn execute(
    plan: &Plan,
    sys: &mut dyn System,
    journal: &mut Journal,
    progress: &mut dyn FnMut(Progress<'_>),
) -> Report {
    let subject = plan.to.as_deref().or(plan.from.as_deref());
    let mut steps = Vec::with_capacity(plan.steps.len());
    let mut sealed: Option<(StepId, String)> = None;
    let mut degraded = false;

    for step in &plan.steps {
        let outcome = if sealed.is_some() {
            StepOutcome::Skipped
        } else {
            progress(Progress::Started(step));
            match run_step(step, sys) {
                Ok(()) => StepOutcome::Done,
                Err(failure) => match step.tier {
                    Tier::Comfort => {
                        degraded = true;
                        StepOutcome::Degraded(failure)
                    }
                    Tier::Guard => {
                        contain(sys);
                        sealed = Some((step.id, failure.message.clone()));
                        StepOutcome::Failed(failure)
                    }
                },
            }
        };
        let (event, detail) = journal_entry(step.id, &outcome);
        journal.record(sys, event, subject, &detail);
        progress(Progress::Finished(step, &outcome));
        steps.push((step.id, outcome));
    }

    let verdict = match sealed {
        Some((step, reason)) => Verdict::Sealed { step, reason },
        None if degraded => Verdict::Degraded,
        None => Verdict::Clean,
    };
    Report { steps, verdict }
}

/// Run one check once. Also used by `daedalus status` to re-verify a live context.
pub fn check_holds(check: &Check, sys: &mut dyn System) -> Result<(), String> {
    let (argv, line) = match check {
        Check::Exits { argv, .. } | Check::OutputContains { argv, .. } => (argv, shell_line(argv)),
    };
    let output = sys.exec(argv).map_err(|e| format!("could not run `{line}`: {e}"))?;
    match check {
        Check::Exits { codes, .. } => match output.status {
            Some(code) if codes.contains(&code) => Ok(()),
            _ => Err(format!("`{line}` {}; {} required", output.describe_status(), check.describe())),
        },
        Check::OutputContains { needle, .. } => {
            if output.combined().contains(needle.as_str()) {
                Ok(())
            } else {
                Err(format!("`{line}` did not report {needle:?}"))
            }
        }
    }
}

/// Absolute and SIP-protected, so nothing earlier on PATH can stand in for it.
pub const SSH_KEYGEN: &str = "/usr/bin/ssh-keygen";
pub const PRESENCE_NAMESPACE: &str = "daedalus-presence";

/// `ssh-keygen` loads its security-key middleware from `SSH_SK_PROVIDER` if set. A caller's
/// environment must not choose what stands in for the hardware, so the variable is removed
/// by an absolute, SIP-protected `env` before `ssh-keygen` starts.
pub const ENV: &str = "/usr/bin/env";

/// Show what an admission asks for, or say why it was not shown. Runs nothing for
/// `Open` and `Refused`.
///
/// What counts as proof, all read from bytes rather than from a `.pub` (which anyone who can
/// write files can forge; fixed 2026-12-09, see README "Security"):
/// 1. the key *file's own header* names an `sk-` key type;
/// 2. `ssh-keygen` (SIP-protected, no injected provider) returns an `sk-` signature;
/// 3. the signature's public key is the key file's public key (no swap between steps);
/// 4. the signature's flags carry user presence (bit 0x01). `ssh-keygen -Y verify` does not
///    check this bit, and a handle whose touch-required flag was cleared asks the key for a
///    silent signature, so the bit is the only evidence a person was there.
///
/// Limit: this proves presence on *some* hardware key the file names. Which keys are trusted
/// is a separate question (a context file is writable; see README "What it does not protect
/// against").
pub fn prove(admission: &Admission, sys: &mut dyn System) -> Result<(), String> {
    let (key, message) = match admission {
        Admission::Open => return Ok(()),
        Admission::Refused(reason) => return Err(reason.clone()),
        Admission::Touch { key, message } => (key, message),
    };
    let text = match sys.read_file(key) {
        Ok(Some(text)) => text,
        Ok(None) => return Err(format!("touch key {} does not exist", key.display())),
        Err(err) => return Err(format!("could not read {}: {err}", key.display())),
    };
    let public = wire::key_file_public(&text).map_err(|e| format!("touch key {}: {e}", key.display()))?;
    let kind = wire::blob_type(&public).map_err(|e| format!("touch key {}: {e}", key.display()))?;
    if !kind.starts_with("sk-") {
        return Err(format!("touch key {} is {kind:?}, not a hardware sk- key; a touch proves nothing", key.display()));
    }
    let argv: Vec<String> = [ENV, "-u", "SSH_SK_PROVIDER", SSH_KEYGEN, "-Y", "sign", "-n", PRESENCE_NAMESPACE, "-f"]
        .iter()
        .map(|s| s.to_string())
        .chain([key.display().to_string()])
        .collect();
    let output = sys.exec_input(&argv, message.as_bytes()).map_err(|e| format!("could not run {SSH_KEYGEN}: {e}"))?;
    if !output.success() {
        return Err(format!("the hardware key did not sign ({})", output.describe_status()));
    }
    let sig = wire::parse_sshsig(&output.stdout).map_err(|e| format!("no usable signature: {e}"))?;
    if sig.public_key != public {
        return Err("the signature is not from the touch key's own public key".into());
    }
    match sig.flags {
        Some(flags) if sig.sig_type.starts_with("sk-") && flags & wire::USER_PRESENT != 0 => Ok(()),
        Some(_) => Err("the key signed without user presence (no touch): refused".into()),
        None => Err(format!("{} is not a security-key signature", sig.sig_type)),
    }
}

fn run_step(step: &Step, sys: &mut dyn System) -> Result<(), Failure> {
    for effect in &step.effects {
        apply(effect, sys).map_err(|message| Failure { kind: FailureKind::Effect, message })?;
    }
    let attempts = step.attempts.max(1);
    let mut attempt = 1;
    loop {
        let failing = step.checks.iter().find_map(|check| check_holds(check, sys).err());
        match failing {
            None => return Ok(()),
            Some(message) if attempt >= attempts => {
                let message = if attempts > 1 { format!("{message} after {attempts} attempts") } else { message };
                return Err(Failure { kind: FailureKind::Check, message });
            }
            Some(_) => {
                sys.pause(Duration::from_secs(1));
                attempt += 1;
            }
        }
    }
}

fn apply(effect: &Effect, sys: &mut dyn System) -> Result<(), String> {
    match effect {
        Effect::Run { argv, tolerate_failure } => match sys.exec(argv) {
            Ok(output) if output.success() || *tolerate_failure => Ok(()),
            Ok(output) => {
                let stderr = output.stderr.lines().next().unwrap_or("").trim();
                let tail = if stderr.is_empty() { String::new() } else { format!(": {stderr}") };
                Err(format!("`{}` {}{tail}", shell_line(argv), output.describe_status()))
            }
            Err(_) if *tolerate_failure => Ok(()),
            Err(err) => Err(format!("could not run `{}`: {err}", argv[0])),
        },
        Effect::Write { path, contents, mode } => {
            sys.write_file(path, contents, *mode).map_err(|e| format!("could not write {}: {e}", path.display()))
        }
    }
}

/// After a guard fails, identity material from either context may be loaded. The agent
/// is the one thing that can be dropped without touching the network — disconnecting
/// the VPN here would expose the real address, which is worse than a stale tunnel.
fn contain(sys: &mut dyn System) {
    let _ = sys.exec(&["ssh-add".to_string(), "-D".to_string()]);
}

fn journal_entry(id: StepId, outcome: &StepOutcome) -> (&'static str, String) {
    let step = id.as_str();
    let kind = |f: &Failure| match f.kind {
        FailureKind::Effect => "effect",
        FailureKind::Check => "check",
    };
    match outcome {
        StepOutcome::Done => ("STEP_DONE", format!("step={step}")),
        StepOutcome::Degraded(f) => ("STEP_DEGRADED", format!("step={step} failed={}", kind(f))),
        StepOutcome::Failed(f) => ("STEP_FAILED", format!("step={step} failed={}", kind(f))),
        StepOutcome::Skipped => ("STEP_SKIPPED", format!("step={step}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal;
    use crate::plan::tests::{catalog, layout};
    use crate::plan::{NETWORK_ATTEMPTS, TUNNEL_PROBE, plan_switch};
    use crate::system::fake::Fake;
    use std::path::PathBuf;

    const JOURNAL: &str = "/cfg/journal.jsonl";

    fn run_switch(sys: &mut Fake, from: Option<&str>, to: &str) -> Report {
        let plan = plan_switch(&catalog(), &layout(), from, to).unwrap();
        let mut journal = Journal::open(sys, PathBuf::from(JOURNAL)).unwrap();
        execute(&plan, sys, &mut journal, &mut |_| {})
    }

    /// The happy path: agent empties, tunnel comes up on the third probe, key loads.
    fn healthy() -> Fake {
        let mut sys = Fake::new();
        sys.on(&["ssh-add", "-l"], 1, "The agent has no identities.\n").on(
            &["ssh-add", "-l"],
            0,
            "256 SHA256:… work (ED25519)\n",
        );
        sys.on(&TUNNEL_PROBE, 0, "interface: en0\n").on(&TUNNEL_PROBE, 0, "interface: en0\n").on(
            &TUNNEL_PROBE,
            0,
            "   route to: 1.1.1.1\n  interface: utun4\n",
        );
        sys
    }

    #[test]
    fn clean_switch_runs_in_security_order() {
        let mut sys = healthy();
        let report = run_switch(&mut sys, Some("home"), "work");
        assert_eq!(report.verdict, Verdict::Clean, "{report:#?}");
        assert_eq!(sys.pauses, 2, "tunnel probe retried until utun appeared");

        let flush = sys.position(&["ssh-add", "-D"]).unwrap();
        let connect = sys.position(&["vpn", "up", "work"]).unwrap();
        let load = sys.position(&["ssh-add", "/u/.ssh/work_ed25519"]).unwrap();
        let browser = sys.position(&["open", "-a", "Safari", "https://example.org/work"]).unwrap();
        assert!(flush < connect && connect < load && load < browser);

        assert_eq!(sys.files[&PathBuf::from("/cfg/active.env")].lines().nth(1), Some("export DAEDALUS_CONTEXT='work'"));
        assert_eq!(journal::verify(&sys.files[&PathBuf::from(JOURNAL)]).unwrap().records, 6);
    }

    #[test]
    fn missing_tunnel_seals_and_nothing_connects_afterwards() {
        let mut sys = Fake::new();
        sys.on(&["ssh-add", "-l"], 1, "The agent has no identities.\n");
        sys.on(&TUNNEL_PROBE, 0, "interface: en0\n");

        let report = run_switch(&mut sys, Some("home"), "work");

        let Verdict::Sealed { step, reason } = &report.verdict else { panic!("{report:#?}") };
        assert_eq!(*step, StepId::Network);
        assert!(reason.contains("utun") && reason.contains(&NETWORK_ATTEMPTS.to_string()), "{reason}");
        assert_eq!(sys.pauses, NETWORK_ATTEMPTS - 1);
        assert!(!sys.ran_program("open"), "browser must never open on an unverified network");
        assert!(!sys.ran(&["ssh-add", "/u/.ssh/work_ed25519"]), "keys must not load on an unverified network");
        assert_eq!(sys.calls.last().unwrap(), &["ssh-add", "-D"], "containment empties the agent");
        assert!(report.steps.iter().skip(2).all(|(_, o)| *o == StepOutcome::Skipped));

        let records = journal::parse(&sys.files[&PathBuf::from(JOURNAL)]);
        assert!(records.iter().any(|r| r.event == "STEP_FAILED" && r.detail == "step=network failed=check"));
        assert!(records.iter().all(|r| !r.detail.contains("vpn up")), "argv never reaches the journal");
    }

    #[test]
    fn failed_connect_command_seals_without_waiting() {
        let mut sys = healthy();
        sys.on(&["vpn", "up", "work"], 7, "");
        let report = run_switch(&mut sys, None, "work");
        assert!(matches!(report.verdict, Verdict::Sealed { step: StepId::Network, .. }));
        assert_eq!(sys.pauses, 0);
        assert!(!sys.ran(&TUNNEL_PROBE), "checks are pointless once an effect failed");
    }

    #[test]
    fn comfort_failure_degrades_but_stays_active() {
        let mut sys = healthy();
        sys.on(&["open", "-a", "Safari", "https://example.org/work"], 1, "");
        let report = run_switch(&mut sys, None, "work");
        assert_eq!(report.verdict, Verdict::Degraded);
        assert_eq!(report.degraded_steps(), vec!["browser"]);
    }

    #[test]
    fn agent_that_refuses_to_empty_seals_before_the_network_changes() {
        let mut sys = Fake::new();
        sys.on(&["ssh-add", "-l"], 0, "256 SHA256:… home (ED25519)\n");
        let report = run_switch(&mut sys, Some("home"), "work");
        assert!(matches!(report.verdict, Verdict::Sealed { step: StepId::SshFlush, .. }));
        assert!(!sys.ran_program("vpn"));
    }

    const SK_KEY: &str = "/u/.ssh/id_ed25519_sk";
    const SK_TYPE: &str = "sk-ssh-ed25519@openssh.com";
    const SIGN: [&str; 10] =
        [ENV, "-u", "SSH_SK_PROVIDER", SSH_KEYGEN, "-Y", "sign", "-n", PRESENCE_NAMESPACE, "-f", SK_KEY];

    fn touch() -> Admission {
        Admission::Touch { key: PathBuf::from(SK_KEY), message: "daedalus-switch presence: run work".into() }
    }

    /// A key file whose header names `kind`, with an optional (possibly lying) `.pub` beside it.
    fn with_key(kind: &str, pub_claims: Option<&str>) -> (Fake, Vec<u8>) {
        let public = wire::tests::public_blob(kind, 1);
        let mut sys = Fake::new();
        sys.files.insert(PathBuf::from(SK_KEY), wire::tests::key_file(&public));
        if let Some(claim) = pub_claims {
            sys.files.insert(PathBuf::from(format!("{SK_KEY}.pub")), format!("{claim} AAAA… you@host\n"));
        }
        (sys, public)
    }

    #[test]
    fn open_and_refused_admissions_run_nothing() {
        let mut sys = Fake::new();
        assert_eq!(prove(&Admission::Open, &mut sys), Ok(()));
        assert_eq!(prove(&Admission::Refused("no".into()), &mut sys), Err("no".into()));
        assert!(sys.calls.is_empty());
    }

    #[test]
    fn a_touched_signature_from_the_key_itself_admits() {
        let (mut sys, public) = with_key(SK_TYPE, None);
        sys.on(&SIGN, 0, &wire::tests::signature(&public, SK_TYPE, 0x01));
        assert_eq!(prove(&touch(), &mut sys), Ok(()));
        assert_eq!(sys.calls, vec![SIGN.map(String::from).to_vec()], "provider stripped, SIP ssh-keygen");
        assert_eq!(sys.inputs[&0], b"daedalus-switch presence: run work");
    }

    /// The bypass reproduced against 275892a: an ordinary key with a `.pub` claiming sk-.
    #[test]
    fn a_forged_pub_beside_an_ordinary_key_is_refused_before_signing() {
        let (mut sys, _) = with_key("ssh-ed25519", Some(SK_TYPE));
        let err = prove(&touch(), &mut sys).unwrap_err();
        assert!(err.contains("not a hardware sk- key"), "{err}");
        assert!(sys.calls.is_empty());
    }

    #[test]
    fn a_signature_without_user_presence_is_refused() {
        let (mut sys, public) = with_key(SK_TYPE, None);
        sys.on(&SIGN, 0, &wire::tests::signature(&public, SK_TYPE, 0x00));
        assert!(prove(&touch(), &mut sys).unwrap_err().contains("without user presence"));
        // UV alone (0x04) is not presence either.
        let (mut sys, public) = with_key(SK_TYPE, None);
        sys.on(&SIGN, 0, &wire::tests::signature(&public, SK_TYPE, 0x04));
        assert!(prove(&touch(), &mut sys).is_err());
    }

    #[test]
    fn a_signature_by_another_key_or_of_another_kind_is_refused() {
        let (mut sys, _) = with_key(SK_TYPE, None);
        let other = wire::tests::public_blob(SK_TYPE, 9);
        sys.on(&SIGN, 0, &wire::tests::signature(&other, SK_TYPE, 0x01));
        assert!(prove(&touch(), &mut sys).unwrap_err().contains("not from the touch key"));
        let (mut sys, public) = with_key(SK_TYPE, None);
        sys.on(&SIGN, 0, &wire::tests::signature(&public, "ssh-ed25519", 0));
        assert!(prove(&touch(), &mut sys).unwrap_err().contains("not a security-key signature"));
    }

    #[test]
    fn no_touch_means_no_admission() {
        let (mut sys, _) = with_key(SK_TYPE, None);
        sys.on(&SIGN, 255, "");
        assert!(prove(&touch(), &mut sys).unwrap_err().contains("did not sign"));
        // Exit 0 without a signature (a stand-in that prints nothing) is not a touch either.
        let (mut sys, _) = with_key(SK_TYPE, None);
        sys.on(&SIGN, 0, "");
        assert!(prove(&touch(), &mut sys).unwrap_err().contains("no usable signature"));
        let mut sys = Fake::new();
        assert!(prove(&touch(), &mut sys).unwrap_err().contains("does not exist"));
    }
}

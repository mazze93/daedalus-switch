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
use crate::plan::{Check, Effect, Plan, Step, StepId, Tier, shell_line};
use crate::system::System;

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
}

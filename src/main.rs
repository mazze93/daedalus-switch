// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! daedalus — switch identity contexts in one command, and refuse to call it done until
//! the network and ssh postconditions are verified.
//!
//! Module map:
//!   config  — strict TOML schema, one file per context, validated together
//!   plan    — pure: (catalog, origin, target) → ordered guard/comfort steps
//!   engine  — runs a plan; guard failure seals, comfort failure degrades
//!   system  — the only door to the machine (real `Host`, test `Fake`)
//!   journal — append-only hash-chained record of what happened
//!   state   — what daedalus believes now; `status` re-verifies it
//!   check   — read-only audit of files, permissions, keys and the journal
//!   wire    — OpenSSH key and signature bytes (a touch is read from the signature)

mod check;
mod config;
mod engine;
mod error;
mod journal;
mod paths;
mod plan;
mod state;
mod system;
mod wire;

use std::fs::{DirBuilder, File};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::process::ExitCode;
use std::time::Duration;

use config::Catalog;
use engine::{Progress, Report, StepOutcome, Verdict};
use error::{Error, Result};
use journal::Journal;
use paths::Layout;
use plan::{Plan, StepId, Tier};
use state::State;
use system::{Host, System};

const USAGE: &str = "\
daedalus — switch identity contexts, verified

usage:
  daedalus init              create the private config directory (never overwrites)
  daedalus list              list contexts; ● marks the active one
  daedalus plan <context>    print exactly what a switch would run; changes nothing
  daedalus switch <context>  switch; succeeds only once network and ssh are verified
  daedalus run <context> -- <command> [args…]
                             wear a context for one process: its env, git identity
                             and ssh keys only (no shared agent). Changes nothing
                             global; refuses if the context's tunnel is not up,
                             or if its [agent] policy is deny/aegis or wants a
                             hardware-key touch that does not come.
  daedalus status            show the active context and re-verify it right now
  daedalus check             audit config, permissions, ssh keys and the journal
  daedalus log [n]           show the last n journal records (default 20)
  daedalus log --verify      verify the journal's hash chain
  daedalus seal              panic button: empty ssh-agent, quit browsers, clear
                             the clipboard, sleep the display. The VPN stays up.

config: $DAEDALUS_HOME, else $XDG_CONFIG_HOME/daedalus-switch, else ~/.config/daedalus-switch
exit:   0 ok · 1 degraded, drift or audit failure · 2 usage or config error · 3 sealed or refused
";

/// Generous: a VPN client may block while it negotiates.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(90);

const EXIT_ATTENTION: u8 = 1;
const EXIT_SEALED: u8 = 3;

enum Command {
    Help,
    Init,
    List,
    Plan(String),
    Switch(String),
    Run(String, Vec<String>),
    Status,
    Check,
    Log(usize),
    LogVerify,
    Seal,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse(&args).and_then(run) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("× {err}");
            ExitCode::from(2)
        }
    }
}

fn parse(args: &[String]) -> Result<Command> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let command = match words.as_slice() {
        [] | ["help"] | ["-h"] | ["--help"] => Command::Help,
        ["init"] => Command::Init,
        ["list"] => Command::List,
        ["plan", name] => Command::Plan(name.to_string()),
        ["switch", name] => Command::Switch(name.to_string()),
        ["run", name, "--", program, rest @ ..] => {
            let mut argv = vec![program.to_string()];
            argv.extend(rest.iter().map(|s| s.to_string()));
            Command::Run(name.to_string(), argv)
        }
        ["status"] => Command::Status,
        ["check"] => Command::Check,
        ["log"] => Command::Log(20),
        ["log", "--verify"] => Command::LogVerify,
        ["log", n] => Command::Log(n.parse().map_err(|_| Error::Usage(format!("not a count: {n:?}")))?),
        ["seal"] => Command::Seal,
        _ => return Err(Error::Usage(format!("unrecognised command: {}\n\n{USAGE}", words.join(" ")))),
    };
    Ok(command)
}

fn run(command: Command) -> Result<ExitCode> {
    if let Command::Help = command {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    let layout = Layout::from_env()?;
    let mut host = Host::new(COMMAND_TIMEOUT);
    match command {
        Command::Help => Ok(ExitCode::SUCCESS),
        Command::Init => init(&layout),
        Command::List => list(&layout, &mut host),
        Command::Plan(name) => show_plan(&layout, &mut host, &name),
        Command::Switch(name) => switch(&layout, &mut host, &name),
        Command::Run(name, argv) => run_as(&layout, &mut host, &name, &argv),
        Command::Status => status(&layout, &mut host),
        Command::Check => audit(&layout),
        Command::Log(lines) => log(&layout, &mut host, lines),
        Command::LogVerify => log_verify(&layout, &mut host),
        Command::Seal => seal(&layout, &mut host),
    }
}

fn init(layout: &Layout) -> Result<ExitCode> {
    for dir in [layout.root.clone(), layout.contexts_dir()] {
        DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(|e| Error::io(&dir, e))?;
    }
    println!("✓ {}", layout.contexts_dir().display());
    println!("→ add one <name>.toml per identity there (examples/contexts/ in the repo)");
    println!("→ then add this line to ~/.zshrc so new shells see the active context:");
    let env = plan::sh_quote(&layout.env_file().display().to_string());
    println!("    [ -r {env} ] && . {env}");
    println!("→ then run `daedalus check`");
    Ok(ExitCode::SUCCESS)
}

fn list(layout: &Layout, host: &mut Host) -> Result<ExitCode> {
    require_root(layout)?;
    let catalog = Catalog::load(layout)?;
    let current = state::load(host, &layout.state_file())?;
    for ctx in catalog.iter() {
        let mark = if current.active() == Some(ctx.name.as_str()) { "●" } else { " " };
        println!("{mark} {:<14} {}", ctx.name, ctx.description);
    }
    Ok(ExitCode::SUCCESS)
}

fn show_plan(layout: &Layout, host: &mut Host, name: &str) -> Result<ExitCode> {
    require_root(layout)?;
    let catalog = Catalog::load(layout)?;
    let current = state::load(host, &layout.state_file())?;
    let plan = plan::plan_switch(&catalog, layout, current.active(), name)?;
    print_plan(&plan);
    Ok(ExitCode::SUCCESS)
}

fn switch(layout: &Layout, host: &mut Host, name: &str) -> Result<ExitCode> {
    require_root(layout)?;
    let _lock = acquire_lock(layout)?;
    let catalog = Catalog::load(layout)?;
    let before = state::load(host, &layout.state_file())?;
    let plan = plan::plan_switch(&catalog, layout, before.active(), name)?;
    let policy = catalog.get(name)?.agent.policy.as_str();
    let mut journal = Journal::open(host, layout.journal_file()).map_err(Error::Journal)?;

    // Before any step: a refused switch changes nothing, not even the state file.
    if let Err(reason) = admit(host, &plan.admission, name) {
        journal.record(host, "SWITCH_REFUSED", Some(name), &format!("policy={policy}"));
        print_journal_errors(&journal);
        eprintln!("× refusing to switch to {name}: {reason}");
        return Ok(ExitCode::from(EXIT_SEALED));
    }

    let from = plan.from.as_deref().unwrap_or("-");
    journal.record(host, "SWITCH_BEGIN", Some(name), &format!("from={from} policy={policy}"));
    println!("switch {} → {name}", plan.from.as_deref().unwrap_or("(none)"));
    let report = engine::execute(&plan, host, &mut journal, &mut print_progress);

    let since = host.now();
    let after = match &report.verdict {
        Verdict::Sealed { step, reason } => State::Sealed {
            context: Some(name.to_string()),
            since,
            step: step.as_str().to_string(),
            reason: reason.clone(),
        },
        Verdict::Clean | Verdict::Degraded => {
            State::Active { context: name.to_string(), since, degraded: report.degraded_steps() }
        }
    };
    state::save(host, &layout.state_file(), &after)?;
    let event = match report.verdict {
        Verdict::Clean => "SWITCH_ACTIVE",
        Verdict::Degraded => "SWITCH_DEGRADED",
        Verdict::Sealed { .. } => "SWITCH_SEALED",
    };
    journal.record(host, event, Some(name), "");
    print_journal_errors(&journal);
    Ok(conclude(&report, name))
}

/// Verify preconditions, journal the run, then replace this process with the command.
/// On success this never returns: the command's exit status is the caller's.
fn run_as(layout: &Layout, host: &mut Host, name: &str, argv: &[String]) -> Result<ExitCode> {
    require_root(layout)?;
    let catalog = Catalog::load(layout)?;
    let plan = plan::plan_run(&catalog, layout, name)?;
    let program =
        std::path::Path::new(&argv[0]).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    // Cheapest and least interactive first: a policy refusal runs nothing, and nobody is
    // asked to touch a key for a run that the tunnel check would refuse anyway.
    let refusal = match state::load(host, &layout.state_file())? {
        State::Sealed { .. } => Some("the machine is sealed".to_string()),
        State::Idle | State::Active { .. } => match &plan.admission {
            plan::Admission::Refused(reason) => Some(reason.clone()),
            admission => plan
                .preconditions
                .iter()
                .find_map(|check| engine::check_holds(check, host).err())
                .or_else(|| admit(host, admission, name).err()),
        },
    };

    {
        // Held only while journaling, so a long-running command never blocks a switch.
        let _lock = acquire_lock(layout)?;
        let mut journal = Journal::open(host, layout.journal_file()).map_err(Error::Journal)?;
        let event = if refusal.is_some() { "RUN_REFUSED" } else { "RUN" };
        journal.record(host, event, Some(name), &format!("program={program} policy={}", plan.policy.as_str()));
        print_journal_errors(&journal);
    }

    if let Some(reason) = refusal {
        eprintln!("× refusing to run as {name}: {reason}");
        return Ok(ExitCode::from(EXIT_SEALED));
    }

    let mut command = std::process::Command::new(&argv[0]);
    command.args(&argv[1..]).envs(&plan.set);
    for key in &plan.unset {
        command.env_remove(key);
    }
    let err = std::os::unix::process::CommandExt::exec(&mut command);
    Err(Error::Usage(format!("could not run {}: {err}", argv[0])))
}

fn seal(layout: &Layout, host: &mut Host) -> Result<ExitCode> {
    require_root(layout)?;
    let _lock = acquire_lock(layout)?;
    let before = state::load(host, &layout.state_file())?;
    let plan = plan::plan_seal(before.active().map(str::to_string));
    let mut journal = Journal::open(host, layout.journal_file()).map_err(Error::Journal)?;

    journal.record(host, "SEAL_BEGIN", before.active(), "by=user");
    println!("seal");
    let report = engine::execute(&plan, host, &mut journal, &mut print_progress);
    let since = host.now();
    let after = State::Sealed {
        context: before.active().map(str::to_string),
        since,
        step: "seal".into(),
        reason: "sealed by user".into(),
    };
    state::save(host, &layout.state_file(), &after)?;
    journal.record(host, "SEALED", before.active(), "by=user");
    print_journal_errors(&journal);

    let degraded = report.degraded_steps();
    if degraded.is_empty() {
        println!("✓ sealed. The VPN was left as it was.\n→ `daedalus switch <context>` when ready");
        Ok(ExitCode::SUCCESS)
    } else {
        println!("! sealed with gaps: {}", degraded.join(", "));
        Ok(ExitCode::from(EXIT_ATTENTION))
    }
}

fn status(layout: &Layout, host: &mut Host) -> Result<ExitCode> {
    require_root(layout)?;
    match state::load(host, &layout.state_file())? {
        State::Idle => {
            println!("no context active");
            Ok(ExitCode::SUCCESS)
        }
        State::Sealed { context, since, step, reason } => {
            let what = context.map(|c| format!(" (was entering or leaving {c})")).unwrap_or_default();
            println!("× sealed since {}{what}", journal::format_utc(since));
            println!("  at {step}: {reason}");
            println!("→ fix the cause, then `daedalus switch <context>`");
            Ok(ExitCode::from(EXIT_SEALED))
        }
        State::Active { context, since, degraded } => {
            println!("● {context} since {}", journal::format_utc(since));
            if !degraded.is_empty() {
                println!("  ! degraded at switch time: {}", degraded.join(", "));
            }
            let catalog = Catalog::load(layout)?;
            let plan = plan::plan_switch(&catalog, layout, Some(&context), &context)?;
            let mut drift = false;
            // Only the postconditions of being *in* the context. The flush check
            // ("agent is empty") describes the moment of switching, not the steady state.
            let live = plan.steps.iter().filter(|s| matches!(s.id, StepId::Network | StepId::SshLoad));
            for check in live.flat_map(|step| &step.checks) {
                match engine::check_holds(check, host) {
                    Ok(()) => println!("  ✓ {}", check.describe()),
                    Err(reason) => {
                        drift = true;
                        println!("  × {reason}");
                    }
                }
            }
            if drift {
                println!("! the machine no longer matches {context}: `daedalus switch {context}` or `daedalus seal`");
                Ok(ExitCode::from(EXIT_ATTENTION))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
    }
}

fn audit(layout: &Layout) -> Result<ExitCode> {
    let findings = check::run(layout);
    for finding in &findings {
        let mark = match finding.level {
            check::Level::Pass => "✓",
            check::Level::Warn => "!",
            check::Level::Fail => "×",
        };
        println!("{mark} {}", finding.text);
    }
    if findings.iter().any(|f| f.level == check::Level::Fail) {
        Ok(ExitCode::from(EXIT_ATTENTION))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn log(layout: &Layout, host: &mut Host, lines: usize) -> Result<ExitCode> {
    require_root(layout)?;
    let path = layout.journal_file();
    let text = host.read_file(&path).map_err(|e| Error::io(&path, e))?.unwrap_or_default();
    let records = journal::parse(&text);
    for record in &records[records.len().saturating_sub(lines)..] {
        println!(
            "{}  {:<15} {:<12} {}",
            journal::format_utc(record.ts),
            record.event,
            record.context.as_deref().unwrap_or("-"),
            record.detail
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn log_verify(layout: &Layout, host: &mut Host) -> Result<ExitCode> {
    require_root(layout)?;
    let path = layout.journal_file();
    let text = host.read_file(&path).map_err(|e| Error::io(&path, e))?.unwrap_or_default();
    match journal::verify(&text) {
        Ok(summary) => {
            println!("✓ {} record(s), chain intact", summary.records);
            println!("  head {}", summary.head);
            Ok(ExitCode::SUCCESS)
        }
        Err(problem) => {
            println!("× {problem}");
            Ok(ExitCode::from(EXIT_ATTENTION))
        }
    }
}

/// Prompt only when a person is being asked for something, then prove it.
fn admit(host: &mut Host, admission: &plan::Admission, name: &str) -> std::result::Result<(), String> {
    if let plan::Admission::Touch { key, .. } = admission {
        eprintln!("→ touch the security key ({}) to wear {name}", key.display());
    }
    engine::prove(admission, host)
}

fn print_plan(plan: &Plan) {
    println!("plan {} → {}", plan.from.as_deref().unwrap_or("(none)"), plan.to.as_deref().unwrap_or("(sealed)"));
    println!(" 0. admit   {}", plan.admission.describe());
    for (index, step) in plan.steps.iter().enumerate() {
        let tier = match step.tier {
            Tier::Guard => "guard",
            Tier::Comfort => "comfort",
        };
        println!("{:>2}. {tier:<7} {:<12} {}", index + 1, step.id.as_str(), step.summary);
        for effect in &step.effects {
            println!("      $ {}", effect.describe());
        }
        for check in &step.checks {
            println!("      ✓ when {}", check.describe());
        }
        if step.attempts > 1 {
            println!("      (checks retried up to {} times, 1s apart)", step.attempts);
        }
    }
    println!("guards seal on failure: ssh-agent is emptied and nothing after runs.");
}

fn print_progress(event: Progress<'_>) {
    match event {
        Progress::Started(step) if step.attempts > 1 => {
            println!("  … {:<12} {}", step.id.as_str(), step.summary);
        }
        Progress::Started(_) => {}
        Progress::Finished(step, outcome) => {
            let id = step.id.as_str();
            match outcome {
                StepOutcome::Done => println!("  ✓ {id:<12} {}", step.summary),
                StepOutcome::Degraded(f) => println!("  ! {id:<12} {}", f.message),
                StepOutcome::Failed(f) => println!("  × {id:<12} {}", f.message),
                StepOutcome::Skipped => println!("  - {id:<12} skipped (sealed)"),
            }
        }
    }
}

fn conclude(report: &Report, name: &str) -> ExitCode {
    match &report.verdict {
        Verdict::Clean => {
            println!("✓ {name} active; network and ssh verified");
            ExitCode::SUCCESS
        }
        Verdict::Degraded => {
            println!(
                "! {name} active; guards verified, but these did not finish: {}",
                report.degraded_steps().join(", ")
            );
            ExitCode::from(EXIT_ATTENTION)
        }
        Verdict::Sealed { step, reason } => {
            println!("× SEALED at {}: {reason}", step.as_str());
            println!("  ssh-agent was emptied and nothing after {} ran.", step.as_str());
            println!("→ fix the cause, then `daedalus switch {name}` again");
            ExitCode::from(EXIT_SEALED)
        }
    }
}

fn print_journal_errors(journal: &Journal) {
    for err in &journal.errors {
        eprintln!("! journal: {err}");
    }
}

fn require_root(layout: &Layout) -> Result<()> {
    if layout.contexts_dir().is_dir() {
        Ok(())
    } else {
        Err(Error::Usage(format!("no contexts at {}; run `daedalus init`", layout.contexts_dir().display())))
    }
}

fn acquire_lock(layout: &Layout) -> Result<File> {
    let path = layout.lock_file();
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| Error::io(&path, e))?;
    file.try_lock().map_err(|_| Error::Busy)?;
    Ok(file)
}

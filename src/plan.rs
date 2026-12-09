// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! Pure planning: (catalog, origin, target) → an ordered list of steps.
//!
//! Nothing in this module touches the machine. A plan is a value: `daedalus plan` prints
//! it, tests assert on it, and the engine is the only thing that turns it into effects.
//!
//! Order is the security argument, so it is fixed here and nowhere else:
//!
//! 1. leave hooks (comfort)    — the outgoing context gets to save its state
//! 2. ssh flush   (guard)      — the outgoing identity's keys leave the agent first
//! 3. network     (guard)      — reconnect, then *prove* the tunnel
//! 4. ssh load    (guard)      — only now load the incoming identity's keys
//! 5. filesystem, env, focus, terminal, browser, enter hooks (comfort)
//!
//! Nothing that opens a connection (browser, hooks) is reachable unless every guard
//! before it verified.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::config::{AgentPolicy, Argv, BrowserApp, Catalog, Context};
use crate::error::Result;
use crate::paths::Layout;

/// Asks the kernel which interface a packet to a public address would leave through.
/// No packet is sent. Full-tunnel VPNs on macOS install 0/1 + 128/1 routes on a `utun`
/// interface, so this resolves to the tunnel exactly when traffic would use it.
pub const TUNNEL_PROBE: [&str; 4] = ["route", "-n", "get", "1.1.1.1"];
pub const TUNNEL_NEEDLE: &str = "interface: utun";
/// A VPN takes a few seconds to come up; network checks are retried once a second.
pub const NETWORK_ATTEMPTS: u32 = 20;
const SPOTLIGHT_MARKER: &str = ".metadata_never_index";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Must verify. Failure seals: identities are dropped and nothing further runs.
    Guard,
    /// Best effort. Failure is reported and the switch continues.
    Comfort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepId {
    LeaveHooks,
    SshFlush,
    Network,
    SshLoad,
    Filesystem,
    Environment,
    Focus,
    Terminal,
    Browser,
    EnterHooks,
    SealSsh,
    SealBrowsers,
    SealClipboard,
    SealScreen,
}

impl StepId {
    pub fn as_str(self) -> &'static str {
        match self {
            StepId::LeaveHooks => "leave-hooks",
            StepId::SshFlush => "ssh-flush",
            StepId::Network => "network",
            StepId::SshLoad => "ssh-load",
            StepId::Filesystem => "filesystem",
            StepId::Environment => "environment",
            StepId::Focus => "focus",
            StepId::Terminal => "terminal",
            StepId::Browser => "browser",
            StepId::EnterHooks => "enter-hooks",
            StepId::SealSsh => "seal-ssh",
            StepId::SealBrowsers => "seal-browsers",
            StepId::SealClipboard => "seal-clipboard",
            StepId::SealScreen => "seal-screen",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Run a program. `tolerate_failure` is for commands whose exit code carries no
    /// information (e.g. disconnecting a VPN that is already down); the step's checks
    /// decide whether the world is right.
    Run { argv: Argv, tolerate_failure: bool },
    /// Atomically replace a file with `contents` at `mode`.
    Write { path: PathBuf, contents: String, mode: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    Exits { argv: Argv, codes: Vec<i32> },
    OutputContains { argv: Argv, needle: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: StepId,
    pub tier: Tier,
    pub summary: String,
    pub effects: Vec<Effect>,
    pub checks: Vec<Check>,
    pub attempts: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub from: Option<String>,
    pub to: Option<String>,
    /// What must be shown before the first step runs. Part of the plan, so `daedalus plan`
    /// prints it and nothing decides it later.
    pub admission: Admission,
    pub steps: Vec<Step>,
}

/// Which way an identity is being put on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Door {
    Switch,
    Run,
}

impl Door {
    pub fn as_str(self) -> &'static str {
        match self {
            Door::Switch => "switch",
            Door::Run => "run",
        }
    }
}

/// The gate in front of a context, derived from `[agent] policy` (table in `config.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Open,
    /// A hardware key must sign `message`; the key refuses without a physical touch.
    Touch {
        key: PathBuf,
        message: String,
    },
    Refused(String),
}

/// Pure: the policy decides, the engine only proves. A refusal never runs anything.
pub fn admission(ctx: &Context, layout: &Layout, door: Door) -> Admission {
    let touch = || match &ctx.agent.touch_key {
        Some(key) => Admission::Touch {
            key: layout.expand(key),
            message: format!("daedalus-switch presence: {} {}", door.as_str(), ctx.name),
        },
        // Unreachable for a validated catalog; refuse rather than open if it ever is.
        None => Admission::Refused(format!("agent.policy = {} has no touch_key", ctx.agent.policy.as_str())),
    };
    match (ctx.agent.policy, door) {
        (AgentPolicy::Allow, _) => Admission::Open,
        (AgentPolicy::Touch, _) | (AgentPolicy::Deny | AgentPolicy::Aegis, Door::Switch) => touch(),
        (AgentPolicy::Deny, Door::Run) => Admission::Refused(format!(
            "agent.policy = deny: {} is never worn by a single process; `daedalus switch {}` instead",
            ctx.name, ctx.name
        )),
        (AgentPolicy::Aegis, Door::Run) => Admission::Refused(
            "agent.policy = aegis: praxis-aegis grants are not implemented yet, so nothing can be granted".into(),
        ),
    }
}

impl Admission {
    pub fn describe(&self) -> String {
        match self {
            Admission::Open => "open: no proof of presence required".into(),
            Admission::Touch { key, .. } => {
                format!("touch: {} must sign (hardware key, physical touch)", key.display())
            }
            Admission::Refused(reason) => format!("refused: {reason}"),
        }
    }
}

impl Step {
    fn new(id: StepId, tier: Tier, summary: impl Into<String>, effects: Vec<Effect>, checks: Vec<Check>) -> Step {
        Step { id, tier, summary: summary.into(), effects, checks, attempts: 1 }
    }
}

pub fn plan_switch(catalog: &Catalog, layout: &Layout, from: Option<&str>, to: &str) -> Result<Plan> {
    let target = catalog.get(to)?;
    // A context that was deleted since it was active must not block leaving it.
    let origin = from.filter(|name| *name != to).and_then(|name| catalog.get(name).ok());
    let mut steps = Vec::new();

    if let Some(origin) = origin
        && !origin.hooks.on_leave.is_empty()
    {
        steps.push(Step::new(
            StepId::LeaveHooks,
            Tier::Comfort,
            format!("{} leave hook(s) of {}", origin.hooks.on_leave.len(), origin.name),
            hook_effects(&origin.hooks.on_leave, &origin.name, layout),
            vec![],
        ));
    }

    if target.ssh.is_some() || origin.is_some_and(|o| o.ssh.is_some()) {
        steps.push(ssh_flush(StepId::SshFlush, Tier::Guard));
    }

    steps.push(network_step(origin, target));

    if let Some(ssh) = &target.ssh
        && !ssh.keys.is_empty()
    {
        let effects =
            ssh.keys.iter().map(|key| run(vec!["ssh-add".into(), layout.expand(key).display().to_string()])).collect();
        steps.push(Step::new(
            StepId::SshLoad,
            Tier::Guard,
            format!("load {} ssh key(s) for {}", ssh.keys.len(), target.name),
            effects,
            vec![Check::Exits { argv: argv(&["ssh-add", "-l"]), codes: vec![0] }],
        ));
    }

    if let Some(step) = filesystem_step(catalog, layout, target) {
        steps.push(step);
    }

    steps.push(Step::new(
        StepId::Environment,
        Tier::Comfort,
        format!("write {} variable(s) to {}", identity_env(target).len(), layout.env_file().display()),
        vec![Effect::Write { path: layout.env_file(), contents: render_env(target), mode: 0o600 }],
        vec![],
    ));

    if let Some(focus) = &target.focus {
        steps.push(Step::new(
            StepId::Focus,
            Tier::Comfort,
            format!("run the Shortcut {:?}", focus.shortcut),
            vec![run(vec!["shortcuts".into(), "run".into(), focus.shortcut.clone()])],
            vec![],
        ));
    }

    if let Some(terminal) = &target.terminal {
        let script = format!(
            "tell application \"iTerm\" to create window with profile {}",
            applescript_string(&terminal.iterm_profile)
        );
        steps.push(Step::new(
            StepId::Terminal,
            Tier::Comfort,
            format!("open an iTerm2 window with profile {:?}", terminal.iterm_profile),
            vec![run(vec!["osascript".into(), "-e".into(), script])],
            vec![],
        ));
    }

    if let Some(browser) = &target.browser {
        let mut command = match browser.app {
            BrowserApp::Safari => argv(&["open", "-a", "Safari"]),
            BrowserApp::Chrome => argv(&["open", "-na", "Google Chrome", "--args"]),
        };
        if let Some(profile) = &browser.chrome_profile {
            command.push(format!("--profile-directory={profile}"));
        }
        command.extend(browser.urls.iter().cloned());
        steps.push(Step::new(
            StepId::Browser,
            Tier::Comfort,
            format!("open {:?} with {} url(s)", browser.app, browser.urls.len()),
            vec![run(command)],
            vec![],
        ));
    }

    if !target.hooks.on_enter.is_empty() {
        steps.push(Step::new(
            StepId::EnterHooks,
            Tier::Comfort,
            format!("{} enter hook(s) of {}", target.hooks.on_enter.len(), target.name),
            hook_effects(&target.hooks.on_enter, &target.name, layout),
            vec![],
        ));
    }

    Ok(Plan {
        from: origin.map(|o| o.name.clone()),
        to: Some(target.name.clone()),
        admission: admission(target, layout, Door::Switch),
        steps,
    })
}

/// The panic button. Every step is attempted regardless of the others, and the network
/// is deliberately left alone: dropping a VPN in a panic exposes the real address.
pub fn plan_seal(active: Option<String>) -> Plan {
    let quit = |app: &str| Effect::Run {
        argv: vec![
            "osascript".into(),
            "-e".into(),
            format!("if application {0} is running then tell application {0} to quit", applescript_string(app)),
        ],
        tolerate_failure: true,
    };
    Plan {
        from: active,
        to: None,
        // Never gated: a panic button that asks for a key is not a panic button.
        admission: Admission::Open,
        steps: vec![
            ssh_flush(StepId::SealSsh, Tier::Comfort),
            Step::new(
                StepId::SealBrowsers,
                Tier::Comfort,
                "quit Safari and Google Chrome",
                vec![quit("Safari"), quit("Google Chrome")],
                vec![],
            ),
            Step::new(
                StepId::SealClipboard,
                Tier::Comfort,
                "empty the clipboard",
                vec![run(argv(&["osascript", "-e", "set the clipboard to \"\""]))],
                vec![],
            ),
            Step::new(
                StepId::SealScreen,
                Tier::Comfort,
                "sleep the display (locks when a password is required on wake)",
                vec![run(argv(&["pmset", "displaysleepnow"]))],
                vec![],
            ),
        ],
    }
}

fn ssh_flush(id: StepId, tier: Tier) -> Step {
    Step::new(
        id,
        tier,
        "remove every identity from ssh-agent",
        vec![Effect::Run { argv: argv(&["ssh-add", "-D"]), tolerate_failure: true }],
        // 1 = agent has no identities, 2 = no agent at all. Either way nothing is loaded.
        vec![Check::Exits { argv: argv(&["ssh-add", "-l"]), codes: vec![1, 2] }],
    )
}

fn network_step(origin: Option<&Context>, target: &Context) -> Step {
    let net = &target.network;
    let mut effects = Vec::new();
    let mut seen: Vec<&Argv> = Vec::new();
    let disconnects = [origin.and_then(|o| o.network.disconnect.as_ref()), net.disconnect.as_ref()];
    for disconnect in disconnects.into_iter().flatten() {
        if !seen.contains(&disconnect) {
            seen.push(disconnect);
            effects.push(Effect::Run { argv: disconnect.clone(), tolerate_failure: true });
        }
    }
    if let Some(connect) = &net.connect {
        effects.push(run(connect.clone()));
    }

    let mut checks = Vec::new();
    if net.require_tunnel {
        checks.push(Check::OutputContains { argv: argv(&TUNNEL_PROBE), needle: TUNNEL_NEEDLE.into() });
    }
    if let Some(probe) = &net.verify {
        checks.push(Check::OutputContains { argv: probe.argv.clone(), needle: probe.expect.clone() });
    }

    let summary = match (&net.connect, net.require_tunnel) {
        (Some(_), true) => "reconnect the VPN and prove traffic routes through a tunnel",
        (Some(_), false) => "reconnect the VPN (tunnel not required by this context)",
        (None, _) => "disconnect the VPN; this context runs direct",
    };
    let mut step = Step::new(StepId::Network, Tier::Guard, summary, effects, checks);
    if net.connect.is_some() && !step.checks.is_empty() {
        step.attempts = NETWORK_ATTEMPTS;
    }
    step
}

fn filesystem_step(catalog: &Catalog, layout: &Layout, target: &Context) -> Option<Step> {
    let mut owned: Vec<(bool, PathBuf)> = catalog
        .iter()
        .flat_map(|ctx| ctx.filesystem.private.iter().map(move |dir| (ctx.name == target.name, dir)))
        .map(|(mine, dir)| (mine, layout.expand(dir)))
        .collect();
    if owned.is_empty() {
        return None;
    }
    // Reveal our own directories first, then hide everyone else's; stable by path.
    owned.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mine = owned.iter().filter(|(m, _)| *m).count();

    let mut effects = Vec::new();
    for (is_mine, dir) in &owned {
        effects.push(Effect::Write { path: dir.join(SPOTLIGHT_MARKER), contents: String::new(), mode: 0o600 });
        let flag = if *is_mine { "nohidden" } else { "hidden" };
        effects.push(run(vec!["chflags".into(), flag.into(), dir.display().to_string()]));
    }
    Some(Step::new(
        StepId::Filesystem,
        Tier::Comfort,
        format!("show {mine} own and hide {} other private director(ies); none indexed", owned.len() - mine),
        effects,
        vec![],
    ))
}

fn hook_effects(hooks: &[Argv], context: &str, layout: &Layout) -> Vec<Effect> {
    let home = layout.home.display().to_string();
    hooks
        .iter()
        .map(|hook| run(hook.iter().map(|arg| arg.replace("{context}", context).replace("{home}", &home)).collect()))
        .collect()
}

/// `daedalus run`: wear a context for one process, not the whole machine.
///
/// Nothing global changes — no VPN, no agent, no Finder. The process gets the context's
/// env and git identity, loses access to the shared ssh-agent, and can only use the
/// context's own keys. The network guard still applies, as a precondition: a context
/// that requires a tunnel cannot be worn off-tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPlan {
    pub context: String,
    pub policy: AgentPolicy,
    pub admission: Admission,
    pub preconditions: Vec<Check>,
    pub set: BTreeMap<String, String>,
    pub unset: Vec<String>,
}

pub fn plan_run(catalog: &Catalog, layout: &Layout, name: &str) -> Result<RunPlan> {
    let ctx = catalog.get(name)?;
    let mut preconditions = Vec::new();
    if ctx.network.require_tunnel {
        preconditions.push(Check::OutputContains { argv: argv(&TUNNEL_PROBE), needle: TUNNEL_NEEDLE.into() });
    }
    if let Some(probe) = &ctx.network.verify {
        preconditions.push(Check::OutputContains { argv: probe.argv.clone(), needle: probe.expect.clone() });
    }

    let mut set: BTreeMap<String, String> = identity_env(ctx).into_iter().collect();
    let mut unset = Vec::new();
    if let Some(ssh) = &ctx.ssh {
        // No agent at all: the shared agent may hold another identity's keys.
        unset.push("SSH_AUTH_SOCK".to_string());
        let mut command = String::from("ssh -o IdentitiesOnly=yes -o IdentityAgent=none");
        for key in &ssh.keys {
            command.push_str(" -i ");
            command.push_str(&sh_quote(&layout.expand(key).display().to_string()));
        }
        set.insert("GIT_SSH_COMMAND".into(), command);
    }
    Ok(RunPlan {
        context: ctx.name.clone(),
        policy: ctx.agent.policy,
        admission: admission(ctx, layout, Door::Run),
        preconditions,
        set,
        unset,
    })
}

/// The variables that make a process *be* a context: its marker, its env, its git
/// identity. Shared by `switch` (the shell env file) and `run` (one process).
pub fn identity_env(ctx: &Context) -> Vec<(String, String)> {
    let mut vars = vec![("DAEDALUS_CONTEXT".to_string(), ctx.name.clone())];
    vars.extend(ctx.env.iter().map(|(k, v)| (k.clone(), v.clone())));
    if let Some(git) = &ctx.git {
        for who in ["AUTHOR", "COMMITTER"] {
            vars.push((format!("GIT_{who}_NAME"), git.name.clone()));
            vars.push((format!("GIT_{who}_EMAIL"), git.email.clone()));
        }
        if let Some(key) = &git.signing_key {
            vars.extend([
                ("GIT_CONFIG_COUNT".to_string(), "2".to_string()),
                ("GIT_CONFIG_KEY_0".to_string(), "user.signingkey".to_string()),
                ("GIT_CONFIG_VALUE_0".to_string(), key.clone()),
                ("GIT_CONFIG_KEY_1".to_string(), "commit.gpgsign".to_string()),
                ("GIT_CONFIG_VALUE_1".to_string(), "true".to_string()),
            ]);
        }
    }
    vars
}

pub fn render_env(ctx: &Context) -> String {
    let mut out = String::from("# Written by daedalus-switch on every switch. Do not edit.\n");
    for (key, value) in identity_env(ctx) {
        out.push_str(&format!("export {key}={}\n", sh_quote(&value)));
    }
    out
}

/// POSIX single-quote: the only character needing care inside '…' is ' itself.
pub fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn applescript_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Render argv the way a reader would type it; quotes only where needed.
pub fn shell_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            let plain = !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,#".contains(c));
            if plain { arg.clone() } else { sh_quote(arg) }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Effect {
    pub fn describe(&self) -> String {
        match self {
            Effect::Run { argv, tolerate_failure: false } => shell_line(argv),
            Effect::Run { argv, tolerate_failure: true } => format!("{}   (exit status ignored)", shell_line(argv)),
            Effect::Write { path, mode, .. } => format!("write {} (mode {mode:o})", path.display()),
        }
    }
}

impl Check {
    pub fn describe(&self) -> String {
        match self {
            Check::Exits { argv, codes } => {
                let codes: Vec<String> = codes.iter().map(i32::to_string).collect();
                format!("`{}` exits {}", shell_line(argv), codes.join(" or "))
            }
            Check::OutputContains { argv, needle } => format!("`{}` reports {needle:?}", shell_line(argv)),
        }
    }
}

fn run(argv: Argv) -> Effect {
    Effect::Run { argv, tolerate_failure: false }
}

fn argv(parts: &[&str]) -> Argv {
    parts.iter().map(|p| p.to_string()).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const WORK: &str = r#"
name = "work"
description = "security work"
[agent]
policy = "touch"
touch_key = "~/.ssh/id_ed25519_sk"
[network]
require_tunnel = true
connect = ["vpn", "up", "work"]
disconnect = ["vpn", "down"]
[ssh]
keys = ["~/.ssh/work_ed25519"]
[env]
ROLE = "it's work"
[git]
name = "W. Orker"
email = "w@example.org"
signing_key = "~/.ssh/work_ed25519.pub"
[browser]
app = "safari"
urls = ["https://example.org/work"]
[filesystem]
private = ["~/Contexts/work"]
[hooks]
on_leave = [["snapshot", "{context}", "{home}/x"]]
"#;

    pub const HOME: &str = r#"
name = "home"
[agent]
policy = "allow"
[network]
require_tunnel = false
disconnect = ["vpn", "down"]
[filesystem]
private = ["~/Contexts/home"]
"#;

    pub fn catalog() -> Catalog {
        Catalog::from_sources(&[
            (PathBuf::from("/c/work.toml"), WORK.to_string()),
            (PathBuf::from("/c/home.toml"), HOME.to_string()),
        ])
        .expect("fixture catalog is valid")
    }

    pub fn layout() -> Layout {
        Layout { root: PathBuf::from("/cfg"), home: PathBuf::from("/u") }
    }

    fn ids(plan: &Plan) -> Vec<StepId> {
        plan.steps.iter().map(|s| s.id).collect()
    }

    #[test]
    fn guards_come_before_anything_that_opens_a_connection() {
        let plan = plan_switch(&catalog(), &layout(), Some("home"), "work").unwrap();
        assert_eq!(
            ids(&plan),
            vec![
                StepId::SshFlush,
                StepId::Network,
                StepId::SshLoad,
                StepId::Filesystem,
                StepId::Environment,
                StepId::Browser,
            ]
        );
        assert!(plan.steps[..3].iter().all(|s| s.tier == Tier::Guard));
        assert!(plan.steps[3..].iter().all(|s| s.tier == Tier::Comfort));
    }

    #[test]
    fn leaving_runs_hooks_with_placeholders_and_dedups_disconnect() {
        let plan = plan_switch(&catalog(), &layout(), Some("work"), "home").unwrap();
        assert_eq!(plan.steps[0].id, StepId::LeaveHooks);
        assert_eq!(plan.steps[0].effects, vec![run(argv(&["snapshot", "work", "/u/x"]))]);
        let network = plan.steps.iter().find(|s| s.id == StepId::Network).unwrap();
        assert_eq!(network.effects.len(), 1, "same disconnect argv runs once");
        assert!(network.checks.is_empty());
        assert_eq!(network.attempts, 1);
        // Work had ssh, so leaving it still empties the agent even though home has none.
        assert!(ids(&plan).contains(&StepId::SshFlush));
        assert!(!ids(&plan).contains(&StepId::SshLoad));
    }

    #[test]
    fn tunnel_is_verified_with_retries() {
        let plan = plan_switch(&catalog(), &layout(), None, "work").unwrap();
        let network = plan.steps.iter().find(|s| s.id == StepId::Network).unwrap();
        assert_eq!(network.attempts, NETWORK_ATTEMPTS);
        assert_eq!(
            network.checks,
            vec![Check::OutputContains { argv: argv(&TUNNEL_PROBE), needle: TUNNEL_NEEDLE.into() }]
        );
    }

    #[test]
    fn filesystem_reveals_own_and_hides_others() {
        let plan = plan_switch(&catalog(), &layout(), None, "home").unwrap();
        let fs = plan.steps.iter().find(|s| s.id == StepId::Filesystem).unwrap();
        let commands: Vec<String> = fs
            .effects
            .iter()
            .filter_map(|e| match e {
                Effect::Run { argv, .. } => Some(argv.join(" ")),
                Effect::Write { .. } => None,
            })
            .collect();
        assert_eq!(commands, vec!["chflags nohidden /u/Contexts/home", "chflags hidden /u/Contexts/work"]);
    }

    #[test]
    fn env_values_are_shell_safe() {
        let work = catalog().get("work").unwrap().clone();
        let rendered = render_env(&work);
        let lines: Vec<&str> = rendered.lines().skip(1).collect();
        assert_eq!(
            &lines[..3],
            ["export DAEDALUS_CONTEXT='work'", "export ROLE='it'\\''s work'", "export GIT_AUTHOR_NAME='W. Orker'"]
        );
        assert!(lines.contains(&"export GIT_CONFIG_VALUE_1='true'"));
    }

    #[test]
    fn run_wears_a_context_for_one_process() {
        let plan = plan_run(&catalog(), &layout(), "work").unwrap();
        assert_eq!(
            plan.preconditions,
            vec![Check::OutputContains { argv: argv(&TUNNEL_PROBE), needle: TUNNEL_NEEDLE.into() }]
        );
        assert_eq!(plan.unset, vec!["SSH_AUTH_SOCK"]);
        assert_eq!(
            plan.set["GIT_SSH_COMMAND"],
            "ssh -o IdentitiesOnly=yes -o IdentityAgent=none -i '/u/.ssh/work_ed25519'"
        );
        assert_eq!(plan.set["GIT_COMMITTER_EMAIL"], "w@example.org");
        assert_eq!(plan.set["DAEDALUS_CONTEXT"], "work");
    }

    #[test]
    fn run_without_ssh_or_tunnel_touches_neither() {
        let plan = plan_run(&catalog(), &layout(), "home").unwrap();
        assert!(plan.preconditions.is_empty());
        assert!(plan.unset.is_empty());
        assert!(!plan.set.contains_key("GIT_SSH_COMMAND"));
    }

    #[test]
    fn admission_follows_policy_and_door() {
        let base = catalog().get("work").unwrap().clone();
        let with = |policy| Context { agent: crate::config::Agent { policy, ..base.agent.clone() }, ..base.clone() };
        let touch = Admission::Touch {
            key: PathBuf::from("/u/.ssh/id_ed25519_sk"),
            message: "daedalus-switch presence: run work".into(),
        };

        assert_eq!(admission(&with(AgentPolicy::Touch), &layout(), Door::Run), touch);
        for policy in [AgentPolicy::Deny, AgentPolicy::Aegis] {
            assert!(matches!(admission(&with(policy), &layout(), Door::Switch), Admission::Touch { .. }));
            assert!(matches!(admission(&with(policy), &layout(), Door::Run), Admission::Refused(_)));
        }
        let home = catalog().get("home").unwrap().clone();
        assert_eq!(admission(&home, &layout(), Door::Run), Admission::Open);
    }

    #[test]
    fn plans_carry_their_admission_and_seal_is_never_gated() {
        let plan = plan_switch(&catalog(), &layout(), None, "work").unwrap();
        assert!(matches!(plan.admission, Admission::Touch { .. }));
        assert_eq!(plan_run(&catalog(), &layout(), "home").unwrap().admission, Admission::Open);
        assert_eq!(plan_seal(Some("work".into())).admission, Admission::Open);
    }

    #[test]
    fn applescript_strings_are_escaped() {
        assert_eq!(applescript_string(r#"a "b" \c"#), r#""a \"b\" \\c""#);
    }

    #[test]
    fn seal_leaves_the_network_alone() {
        let plan = plan_seal(Some("work".into()));
        let touches_network = plan
            .steps
            .iter()
            .flat_map(|s| &s.effects)
            .any(|e| matches!(e, Effect::Run { argv, .. } if argv[0] == "vpn" || argv[0].contains("protonvpn")));
        assert!(!touches_network);
        assert!(plan.steps.iter().all(|s| s.tier == Tier::Comfort));
    }
}

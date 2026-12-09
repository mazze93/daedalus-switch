// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-Commercial
// Copyright (c) 2026 Mazze LeCzzare Frazer

//! Context files: one TOML file per identity, `contexts/<name>.toml`.
//!
//! The schema is strict on purpose. Unknown keys are errors (a typo must never turn a
//! guard off), and the one security decision that matters most — whether a switch must
//! prove it is behind a tunnel — has no default: every context states it.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::paths::Layout;

pub type Argv = Vec<String>;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub network: Network,
    /// Required, no default: who may put this identity on.
    pub agent: Agent,
    #[serde(default)]
    pub ssh: Option<Ssh>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub git: Option<Git>,
    #[serde(default)]
    pub terminal: Option<Terminal>,
    #[serde(default)]
    pub browser: Option<Browser>,
    #[serde(default)]
    pub focus: Option<Focus>,
    #[serde(default)]
    pub filesystem: Filesystem,
    #[serde(default)]
    pub hooks: Hooks,
}

/// Commands are argv arrays, never shell strings: nothing is interpolated by a shell.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    /// Required, no default. `true` means the switch only succeeds once traffic to the
    /// internet routes through a `utun` interface.
    pub require_tunnel: bool,
    #[serde(default)]
    pub connect: Option<Argv>,
    #[serde(default)]
    pub disconnect: Option<Argv>,
    /// Optional provider-specific confirmation, e.g. `protonvpn status` contains "Connected".
    #[serde(default)]
    pub verify: Option<Probe>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub argv: Argv,
    pub expect: String,
}

/// Who may put this identity on, as `switch` (the machine) or `run` (one process).
///
/// daedalus cannot tell an agent from a person: both are the same Unix user. So the
/// policy is stated as what must be *shown*, not who is asking. A touch on a hardware
/// key is something only a person at the machine can produce.
///
/// | policy  | `switch`        | `run`                                    |
/// |---------|-----------------|------------------------------------------|
/// | allow   | no proof        | no proof — any caller, agents included   |
/// | touch   | key touch       | key touch                                |
/// | deny    | key touch       | refused: never worn by a single process  |
/// | aegis   | key touch       | refused until praxis-aegis grants exist  |
///
/// `seal` is never gated: the panic button must always work.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub policy: AgentPolicy,
    /// A FIDO (`sk-`) private key handle; its `.pub` sits beside it. Required by every
    /// policy except `allow`.
    #[serde(default)]
    pub touch_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentPolicy {
    Allow,
    Touch,
    Deny,
    Aegis,
}

impl AgentPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentPolicy::Allow => "allow",
            AgentPolicy::Touch => "touch",
            AgentPolicy::Deny => "deny",
            AgentPolicy::Aegis => "aegis",
        }
    }
}

/// Present = daedalus owns the ssh-agent for this context: the agent is emptied and only
/// these keys are loaded. An empty list is a valid choice ("this identity has no keys").
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ssh {
    pub keys: Vec<String>,
}

/// Who commits are attributed to (and signed by) while this context is worn. Applied
/// through environment variables, so it binds a process, never the global git config.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Git {
    pub name: String,
    pub email: String,
    /// Passed to git as `user.signingkey`; also turns on `commit.gpgsign`.
    #[serde(default)]
    pub signing_key: Option<String>,
}

/// Names daedalus sets itself; a context's `[env]` may not shadow them.
pub const RESERVED_ENV: [&str; 3] = ["DAEDALUS_CONTEXT", "GIT_SSH_COMMAND", "SSH_AUTH_SOCK"];
pub const RESERVED_ENV_PREFIXES: [&str; 3] = ["GIT_AUTHOR_", "GIT_COMMITTER_", "GIT_CONFIG_"];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terminal {
    pub iterm_profile: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserApp {
    Safari,
    Chrome,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Browser {
    pub app: BrowserApp,
    #[serde(default)]
    pub urls: Vec<String>,
    /// Chrome only: the profile *directory* name, e.g. "Profile 2".
    #[serde(default)]
    pub chrome_profile: Option<String>,
}

/// macOS has no supported API for setting a Focus. A Shortcut can, so the user makes one
/// per context ("Set Focus → Security") and names it here.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Focus {
    pub shortcut: String,
}

/// Directories this context owns. While another context is active they are hidden in
/// Finder; they are never indexed by Spotlight. Each context declares only its own
/// directories — nobody maintains a list of everyone else's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filesystem {
    #[serde(default)]
    pub private: Vec<String>,
}

/// Extra commands, run without a shell. Placeholders: `{context}`, `{home}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hooks {
    #[serde(default)]
    pub on_enter: Vec<Argv>,
    #[serde(default)]
    pub on_leave: Vec<Argv>,
}

/// Every context, validated individually and against each other. Ordered by name, so
/// everything derived from it is deterministic.
#[derive(Debug, Clone)]
pub struct Catalog {
    contexts: BTreeMap<String, Context>,
}

impl Catalog {
    pub fn load(layout: &Layout) -> Result<Catalog> {
        let dir = layout.contexts_dir();
        let entries = fs::read_dir(&dir).map_err(|e| Error::io(&dir, e))?;
        let mut files: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
            .collect();
        files.sort();
        let mut sources = Vec::with_capacity(files.len());
        for path in files {
            let text = fs::read_to_string(&path).map_err(|e| Error::io(&path, e))?;
            sources.push((path, text));
        }
        Catalog::from_sources(&sources)
    }

    pub fn from_sources(sources: &[(PathBuf, String)]) -> Result<Catalog> {
        let mut contexts = BTreeMap::new();
        let mut problems = Vec::new();

        for (path, text) in sources {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
            match toml::from_str::<Context>(text) {
                Ok(ctx) => {
                    for problem in validate(&ctx, stem) {
                        problems.push(format!("{}: {problem}", path.display()));
                    }
                    contexts.insert(ctx.name.clone(), ctx);
                }
                Err(err) => problems.push(format!("{}: {}", path.display(), err.to_string().trim())),
            }
        }

        let mut owners: BTreeMap<&str, &str> = BTreeMap::new();
        for ctx in contexts.values() {
            for dir in &ctx.filesystem.private {
                if let Some(other) = owners.insert(dir.as_str(), ctx.name.as_str()) {
                    problems.push(format!("private directory {dir} is claimed by both {other} and {}", ctx.name));
                }
            }
        }

        if contexts.is_empty() && problems.is_empty() {
            problems.push("no context files (*.toml) found".into());
        }
        if !problems.is_empty() {
            return Err(Error::Invalid(problems));
        }
        Ok(Catalog { contexts })
    }

    pub fn get(&self, name: &str) -> Result<&Context> {
        self.contexts.get(name).ok_or_else(|| Error::UnknownContext {
            name: name.to_string(),
            available: self.contexts.keys().cloned().collect(),
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = &Context> {
        self.contexts.values()
    }

    pub fn len(&self) -> usize {
        self.contexts.len()
    }
}

fn validate(ctx: &Context, stem: &str) -> Vec<String> {
    let mut problems = Vec::new();

    if !valid_name(&ctx.name) {
        problems.push(format!("name {:?} must match [a-z][a-z0-9-]{{0,31}}", ctx.name));
    }
    if ctx.name != stem {
        problems.push(format!("name {:?} must equal the file name {stem:?}", ctx.name));
    }

    let net = &ctx.network;
    if net.require_tunnel && net.connect.is_none() {
        problems.push("network.require_tunnel = true needs network.connect".into());
    }
    check_argv(&mut problems, "network.connect", net.connect.as_ref());
    check_argv(&mut problems, "network.disconnect", net.disconnect.as_ref());
    if let Some(probe) = &net.verify {
        check_argv(&mut problems, "network.verify.argv", Some(&probe.argv));
        if probe.expect.is_empty() {
            problems.push("network.verify.expect must not be empty".into());
        }
    }

    match (ctx.agent.policy, &ctx.agent.touch_key) {
        (AgentPolicy::Allow, Some(_)) => {
            problems.push("agent.touch_key only applies when agent.policy is touch, deny or aegis".into())
        }
        (AgentPolicy::Allow, None) => {}
        (policy, None) => {
            problems.push(format!("agent.policy = {:?} needs agent.touch_key (a hardware sk- key)", policy.as_str()))
        }
        (_, Some(key)) => check_path(&mut problems, "agent.touch_key", key),
    }

    if let Some(ssh) = &ctx.ssh {
        for key in &ssh.keys {
            check_path(&mut problems, "ssh.keys", key);
        }
    }

    for (key, value) in &ctx.env {
        if !valid_env_key(key) {
            problems.push(format!("env key {key:?} must match [A-Z_][A-Z0-9_]*"));
        }
        if RESERVED_ENV.contains(&key.as_str()) || RESERVED_ENV_PREFIXES.iter().any(|p| key.starts_with(p)) {
            problems.push(format!("env key {key} is reserved; daedalus sets it from [git]/[ssh]"));
        }
        if value.contains(['\0', '\n', '\r']) {
            problems.push(format!("env value for {key} must be a single line"));
        }
    }

    if let Some(git) = &ctx.git {
        let fields = [
            ("git.name", Some(&git.name)),
            ("git.email", Some(&git.email)),
            ("git.signing_key", git.signing_key.as_ref()),
        ];
        for (field, value) in fields {
            if let Some(value) = value
                && (value.trim().is_empty() || value.chars().any(char::is_control))
            {
                problems.push(format!("{field} must be a non-empty single line"));
            }
        }
        if !git.email.contains('@') {
            problems.push(format!("git.email {:?} is not an address", git.email));
        }
    }

    if let Some(term) = &ctx.terminal
        && (term.iterm_profile.trim().is_empty() || term.iterm_profile.chars().any(char::is_control))
    {
        problems.push("terminal.iterm_profile must be a non-empty single line".into());
    }

    if let Some(browser) = &ctx.browser {
        for url in &browser.urls {
            if !url.starts_with("https://") || url.chars().any(char::is_whitespace) {
                problems.push(format!("browser url {url:?} must be https:// with no whitespace"));
            }
        }
        if browser.chrome_profile.is_some() && browser.app != BrowserApp::Chrome {
            problems.push("browser.chrome_profile only applies to app = \"chrome\"".into());
        }
    }

    if let Some(focus) = &ctx.focus
        && focus.shortcut.trim().is_empty()
    {
        problems.push("focus.shortcut must not be empty".into());
    }

    for dir in &ctx.filesystem.private {
        check_path(&mut problems, "filesystem.private", dir);
    }

    for argv in ctx.hooks.on_enter.iter().chain(&ctx.hooks.on_leave) {
        check_argv(&mut problems, "hooks", Some(argv));
    }

    problems
}

fn check_argv(problems: &mut Vec<String>, field: &str, argv: Option<&Argv>) {
    if let Some(argv) = argv
        && argv.first().is_none_or(|program| program.trim().is_empty())
    {
        problems.push(format!("{field} must be a non-empty argv array"));
    }
}

fn check_path(problems: &mut Vec<String>, field: &str, raw: &str) {
    if !(raw.starts_with("~/") || raw.starts_with('/')) {
        problems.push(format!("{field}: {raw:?} must be absolute or start with ~/"));
    }
    if raw.split('/').any(|part| part == "..") {
        problems.push(format!("{field}: {raw:?} must not contain .."));
    }
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase() || c == '_')
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(files: &[(&str, &str)]) -> Result<Catalog> {
        let sources: Vec<(PathBuf, String)> =
            files.iter().map(|(name, text)| (PathBuf::from(format!("/c/{name}.toml")), text.to_string())).collect();
        Catalog::from_sources(&sources)
    }

    fn problems(files: &[(&str, &str)]) -> Vec<String> {
        match load(files) {
            Err(Error::Invalid(problems)) => problems,
            other => panic!("expected invalid, got {other:?}"),
        }
    }

    const MINIMAL: &str = "name = \"home\"\n[agent]\npolicy = \"allow\"\n[network]\nrequire_tunnel = false\n";

    #[test]
    fn minimal_context_loads() {
        let catalog = load(&[("home", MINIMAL)]).expect("valid");
        assert_eq!(catalog.get("home").unwrap().name, "home");
    }

    #[test]
    fn require_tunnel_has_no_default() {
        let p = problems(&[("home", "name = \"home\"\n[network]\n")]);
        assert!(p[0].contains("require_tunnel"), "{p:?}");
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let p = problems(&[("home", "name = \"home\"\n[network]\nrequire_tunnel = false\nkill_switch = true\n")]);
        assert!(p[0].contains("kill_switch"), "{p:?}");
    }

    #[test]
    fn name_must_match_file() {
        let p = problems(&[("other", MINIMAL)]);
        assert!(p.iter().any(|x| x.contains("must equal the file name")), "{p:?}");
    }

    #[test]
    fn tunnel_requires_connect_command() {
        let p =
            problems(&[("home", "name = \"home\"\n[agent]\npolicy = \"allow\"\n[network]\nrequire_tunnel = true\n")]);
        assert!(p.iter().any(|x| x.contains("needs network.connect")), "{p:?}");
    }

    #[test]
    fn env_keys_urls_and_paths_are_checked() {
        let text = r#"
name = "home"
[agent]
policy = "allow"
[network]
require_tunnel = false
[env]
"bad key" = "x"
DAEDALUS_CONTEXT = "spoof"
[browser]
app = "safari"
urls = ["http://plain.example"]
chrome_profile = "Profile 1"
[filesystem]
private = ["relative/dir", "~/../escape"]
"#;
        let p = problems(&[("home", text)]);
        for needle in ["\"bad key\"", "reserved", "https://", "chrome_profile", "relative/dir", "must not contain .."] {
            assert!(p.iter().any(|x| x.contains(needle)), "missing {needle}: {p:?}");
        }
    }

    #[test]
    fn private_directories_cannot_be_shared() {
        let shared =
            "[agent]\npolicy = \"allow\"\n[network]\nrequire_tunnel = false\n[filesystem]\nprivate = [\"~/Shared\"]\n";
        let a = format!("name = \"a\"\n{shared}");
        let b = format!("name = \"b\"\n{shared}");
        let p = problems(&[("a", &a), ("b", &b)]);
        assert!(p.iter().any(|x| x.contains("claimed by both a and b")), "{p:?}");
    }

    #[test]
    fn agent_policy_has_no_default() {
        let p = problems(&[("home", "name = \"home\"\n[network]\nrequire_tunnel = false\n")]);
        assert!(p[0].contains("agent"), "{p:?}");
    }

    #[test]
    fn gated_policies_need_a_touch_key_and_allow_takes_none() {
        let with = |policy: &str, key: &str| {
            format!("name = \"home\"\n[agent]\npolicy = \"{policy}\"\n{key}[network]\nrequire_tunnel = false\n")
        };
        for policy in ["touch", "deny", "aegis"] {
            let p = problems(&[("home", &with(policy, ""))]);
            assert!(p.iter().any(|x| x.contains("needs agent.touch_key")), "{policy}: {p:?}");
            assert!(load(&[("home", &with(policy, "touch_key = \"~/.ssh/id_sk\"\n"))]).is_ok(), "{policy}");
        }
        let p = problems(&[("home", &with("allow", "touch_key = \"~/.ssh/id_sk\"\n"))]);
        assert!(p.iter().any(|x| x.contains("only applies")), "{p:?}");
        let p = problems(&[("home", &with("sometimes", ""))]);
        assert!(p[0].contains("sometimes"), "unknown policies are rejected: {p:?}");
    }
}

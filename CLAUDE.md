# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

daedalus-switch: a Rust CLI (`daedalus`) that switches a Mac between identity contexts and only
reports success once the network and ssh postconditions are verified. Workspace posture **MAX**
(`~/Projects/WORKSPACE.md`). The repo is public: real context files, persona names, platform URLs
or anything that links identities must never be committed. Fictional examples only, in
`examples/contexts/`.

Rewritten from zsh in Dec 2026. The shell version is in git history; it never ran (see
commit `be1956a` CLAUDE.md for the defect list). History was purged of identity-linking configs on
2026-12-09 — don't reintroduce them.

## Commands

```bash
cargo test                                   # all tests; none touch the machine
cargo test engine::tests::missing_tunnel     # one test by path substring
cargo clippy --all-targets -- -D warnings    # CI gate
cargo fmt --check                            # CI gate (rustfmt.toml: width 120)
cargo build && DAEDALUS_HOME=$PWD/target/smoke target/debug/daedalus plan work
```

Smoke-test against a sandbox root under `target/` (gitignored) via `$DAEDALUS_HOME`. Safe on the real
machine: `list`, `plan`, `status`, `check`, `log`, and `run` (process-scoped, changes nothing global).
**Never run `switch` or `seal` without mazze's go-ahead** — they change the VPN, ssh-agent, Focus,
Finder flags and quit apps. `~/.daedalus` belongs to cert-audit-renewal; this tool uses
`~/.config/daedalus-switch` and must not write to `~/.daedalus`.

## Architecture

Functional core, one imperative door:

- `config.rs` — strict TOML schema (`deny_unknown_fields`), one file per context, validated
  individually and across contexts (e.g. a private dir claimed twice). `network.require_tunnel` has no
  default by design.
- `plan.rs` — pure. `plan_switch(catalog, layout, from, to)` → ordered `Step`s, each with a `Tier`
  (`Guard`/`Comfort`), `Effect`s and `Check`s. `plan_seal`, `plan_run`, `identity_env` too. **Step
  order is the security argument and lives only here** (module doc explains it). Every plan carries
  an `Admission` (`admission(ctx, layout, Door)`) derived from `[agent] policy`, the gate before
  step 1. The policy × door table is in `config.rs`. `seal` is always `Open`.
- `engine.rs` — the only place a plan becomes effects. Effects stop at first failure; checks retry up to
  `attempts`. Guard failure → `contain()` (ssh-add -D) and every later step is `Skipped`. Never rolls
  back. Journals every outcome before the next step. `prove(admission)` reads the key type from
  the key file's header (never the `.pub`, which is forgeable), signs via `/usr/bin/env -u
  SSH_SK_PROVIDER /usr/bin/ssh-keygen -Y sign`, and requires an `sk-` signature by that key with the
  user-present bit (`wire.rs`). `-Y verify` ignores that bit, so never treat a verify exit code as a
  touch. A refused admission runs nothing, and `main.rs` stops before any step or state write.
- `system.rs` — `System` trait: exec / read / atomic write / append / now / pause. `Host` is real;
  `fake::Fake` (tests) scripts per-argv answer queues and records calls. New side effects must go
  through this trait or they are untestable.
- `journal.rs` — append-only hash chain (length-prefixed SHA-256). Records carry event, context, step id.
  **Never put argv, command output or env values in a journal detail** — a test enforces this.
- `state.rs` — `Idle | Active | Sealed` in `state.json`; corrupt files are reported, never reset.
- `check.rs` — read-only audit; inspects files, never runs commands.
- `wire.rs` — OpenSSH key-file and sshsig bytes, read-only: key type, signer, flags byte.
- `main.rs` — argv parsing, printing, the flock (`.lock`) around switch/seal/journal writes.

Exit codes: 0 ok · 1 degraded/drift/audit · 2 usage/config · 3 sealed/refused.

## Conventions

- Commands in config and plans are argv arrays, never shell strings. Strings that do reach a shell or
  AppleScript go through `sh_quote` / `applescript_string`.
- A new step type needs: a `StepId`, a tier decision with its reason, placement in `plan_switch` order,
  and a test in `engine.rs` showing its failure behavior.
- `[agent] policy` has no default, like `require_tunnel`. It is a *presence* requirement, not caller
  detection: daedalus cannot tell an agent from mazze. Don't add "is this an agent?" heuristics (TTY,
  env vars). Same-UID callers can fake them, and a gate that looks real but isn't is worse than none.
  Phases 2–4 (praxis-aegis backend, real T3 approval, seal revokes aegis sessions) are in
  `docs/journal/LEDGER.md`.
- Be honest in docs about limits (README "What it does not protect against"); don't describe cosmetic
  measures (e.g. `chflags hidden`) as isolation.
- Design ledger for the Dec 2026 rewrite: `docs/journal/LEDGER.md`.

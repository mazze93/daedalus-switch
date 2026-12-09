# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

DAEDALUS-switch: a zsh CLI that switches between identity contexts — VPN, iTerm2 profile + SSH key +
env vars, browser + URLs, macOS Focus, filesystem visibility — in one command. Privacy-first,
ADHD-accessible (one command = whole switch). Workspace posture: **MAX** (see `~/Projects/WORKSPACE.md`)
— ask before anything outward-facing; the configs describe real identities, treat them as sensitive.

| Context | Purpose | Data dir (per README/SETUP) |
|---|---|---|
| `daedalus` | Security professional | `~/.daedalus/daedalus` |
| `personal` | Personal | `~/.daedalus/personal` |
| `creator` | Creative work | `~/.daedalus/creative` |
| `organizer` | Community leadership | `~/.daedalus/community` |

Context names and data-dir names differ (`creator`→`creative`, `organizer`→`community`); the
`filesystem.hide_directories` lists in `config/*.yaml` use the data-dir names.

## Current state — read before trusting the README

The README, SETUP.md, INSTALL.md and QUICKSTART.txt describe intended behaviour. As of 2026-12-09 the
code does **not** run end to end. Verified by execution:

- `bin/daedalus` (and every `bin/_*.sh`, `lib/config.sh`, `lib/logging.sh`) assigns `DEADALUS_*`
  (typo) but reads `DAEDALUS_*`. Under `set -u` the dispatcher dies on line 11, so even
  `daedalus help` fails.
- Root detection uses `${BASH_SOURCE[0]}`, which zsh does not set. The zsh idiom is `${0:A:h}`.
- Scripts are tracked as mode 100644 (only `_cognitive.sh` is executable); the dispatcher invokes
  `bin/_*.sh` directly, so they cannot be exec'd as checked in.
- `bin/_terminal.sh` and `bin/_notifications.sh` fail `zsh -n` (heredoc/`fi` structure).
- `get_config_value` greps for the literal key (`vpn.server`) but YAML is nested, so **every dotted
  lookup returns empty** — every step silently no-ops. Values also keep their quotes.
  `get_config_array` uses `BASH_REMATCH` (zsh uses `$match`) and returns garbage.
- **Fail-open:** `bin/_vpn.sh:41-45` treats an empty `vpn.server` as a warning and `return 0`, so the
  orchestrator logs `SWITCH_SUCCESS` and records the context as active with the VPN unchanged.
  Combined with the parser bug above, fixing only the `DEADALUS_*` crash would turn a loud failure
  into a silent false "✓ Successfully switched". **Fix order:** make the config reader resolve
  nested keys and make a missing VPN server abort the switch (non-zero) *before* fixing the crash.
- `validate_context` is defined in both `lib/config.sh` and `lib/validation.sh` with different
  root logic; whichever is sourced last wins.
- `bin/_status.sh` uses `grep -oP` (GNU-only; macOS grep has no `-P`).
- `lib/state.sh` hardcodes `~/.daedalus/state` while everything else is script-relative.
- `config/daedalus.yaml` has a malformed line `clear_browsing_ false` (should be
  `clear_browsing_data: false`, the key `_browser.sh` reads).
- `bin/_cognitive.sh` falls back to `~/Code/ContextSynapse/.build/...`; ContextSynapse actually
  lives at `~/Projects/cognitive/context-synapse`. Stale path.
- `VERIFY.sh` expects exactly 3 lib files (there are 4) and its context-dir check always passes.

Fixing these is real work, not a doc tweak — confirm scope with mazze before starting.

## Architecture

```
bin/daedalus            dispatcher: switch|status|audit|log|emergency-kill|help
  └─ bin/_switch.sh     orchestrator, runs each step as a subprocess with the context name
       ├─ _vpn.sh            FATAL on failure — aborts the switch
       ├─ _terminal.sh       non-fatal (logs SWITCH_STEP_WARNING)
       ├─ _browser.sh        non-fatal
       ├─ _notifications.sh  non-fatal
       └─ _filesystem.sh     non-fatal
     _cognitive.sh      optional, sourced by _switch.sh: save/load ContextSynapse state around the switch
lib/config.sh           YAML read via grep/awk (no real parser): get_config_value, get_config_array
lib/logging.sh          log_event TYPE "k=v ..." → logs/audit.log, chmod 600 on every write
lib/state.sh            current context → ~/.daedalus/state/current
lib/validation.sh       context/VPN/browser config checks, permission checks (stat -f, BSD)
config/<context>.yaml   one file per context; a context exists iff its YAML has a top-level `context:`
```

- Every step script re-derives the root and re-sources the libs itself; they share no shell state
  with the dispatcher. Each step re-reads the YAML by context name.
- `local` is used at the top level of step scripts (`_switch.sh`, `_vpn.sh`, `_status.sh`) and
  they `return` instead of `exit`. That only works because zsh tolerates it — keep it in mind when
  refactoring, and don't port to bash without fixing.
- Audit-log event names (`SWITCH_START`, `SWITCH_SUCCESS`, `SWITCH_FAILED`, `SWITCH_STEP_FAILED`,
  `SWITCH_STEP_WARNING`, `VPN_*`, `EMERGENCY_KILL`, …) are parsed back by `_status.sh`
  (`context=` field) — renaming them breaks status detection.
- Adding a context = new `config/<name>.yaml` + update the hardcoded lists in `bin/daedalus`
  (usage/help text) and the `hide_directories` lists of the other contexts.

## Install path collision

The documented install is `git clone … ~/.daedalus`. On this machine `~/.daedalus` already exists
and holds the **cert-audit-renewal** install (`~/.daedalus/bin/_cert_audit.sh`, source of record
`~/Projects/tools/cert-audit-renewal`) plus its logs. Do not clone, symlink or `chmod` into
`~/.daedalus` without asking. Develop and test from this repo checkout.

## Checking changes

There is no test suite or CI (CodeQL/ShellCheck workflow was removed — see git log).

Syntax-check everything (zsh is the real interpreter):

```bash
for f in bin/* lib/*.sh VERIFY.sh; do zsh -n "$f" || echo "FAIL $f"; done
```

ShellCheck has no zsh mode; `--shell=bash` gives useful-but-noisy hints only:

```bash
shellcheck --shell=bash -e SC2168,SC2034 bin/_*.sh lib/*.sh
```

Exercise the config parser without side effects:

```bash
zsh -c 'source lib/config.sh; DAEDALUS_CONFIG=$PWD/config; get_config_value daedalus vpn.server'
```

Safe to run: `daedalus help`, `status`, `log`, `audit` (read-only). **Never run `switch` or
`emergency-kill` without explicit go-ahead** — they disconnect the VPN, open/close apps, change
Focus, hide directories, and `emergency-kill` quits browsers/iTerm2 and clears clipboard and recent
files on the live machine. `VERIFY.sh` checks `~/.daedalus`, not this checkout.

## Platform assumptions

macOS only: `osascript` (iTerm2, Safari, System Preferences), `open x-apple.systempreferences:`,
`stat -f`, `chflags hidden`, `mdutil`, `pbcopy`. VPN via `protonvpn` CLI (`connect --servername`,
`killswitch on`) — not installed on this machine at last check.

## Security rules (from the original design)

- VPN kill-switch per context; SSH keys 400; audit log and state file 600.
- No telemetry, no network calls beyond the VPN client; nothing leaves the machine.
- SOGI data: encryption-by-default; never log identity-revealing values (keys, URLs, env values)
  to the audit log — event details are `key=value` context/step names only.

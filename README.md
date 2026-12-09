# daedalus-switch

![Platform](https://img.shields.io/badge/platform-macOS-blue)
![Language](https://img.shields.io/badge/rust-2024-orange)
![Status](https://img.shields.io/badge/status-beta-yellow)

One command moves a Mac from one identity to another — VPN, ssh keys, git identity,
environment, Focus, terminal, browser, private folders — and **refuses to call it done
until the parts that can expose you are verified.**

```
daedalus switch work
switch home → work
  ✓ ssh-flush    remove every identity from ssh-agent
  … network      reconnect the VPN and prove traffic routes through a tunnel
  ✓ network      reconnect the VPN and prove traffic routes through a tunnel
  ✓ ssh-load     load 1 ssh key(s) for work
  ✓ filesystem   show 1 own and hide 1 other private director(ies); none indexed
  ✓ environment  write 7 variable(s) to ~/.config/daedalus-switch/active.env
  ! browser      `open -na 'Google Chrome' …` exited 1
! work active; guards verified, but these did not finish: browser
```

## Why

Keeping several legitimate identities apart by hand is ten steps of willpower, and one
missed step is an exposure. The first version of this tool automated the steps but not
the *truth*: it reported success whenever nothing crashed, so a VPN that never connected
still printed "✓ Successfully switched". This version is built around the opposite rule:

> A switch is a claim about the machine. Claims are verified, or they are not made.

## Design in one screen

**plan → execute → verify.** `daedalus plan <context>` prints every command a switch
would run, in order, and changes nothing. `switch` runs that same plan.

**Two tiers.**

| Tier | Steps | On failure |
|---|---|---|
| guard | ssh-flush, network, ssh-load | **seal**: empty the ssh-agent, skip everything after, exit 3 |
| comfort | filesystem, environment, focus, terminal, browser, hooks | report, continue, exit 1 |

**Order is the security argument.** The outgoing identity's keys leave the agent before
the network changes; the incoming identity's keys load only after the tunnel is proven;
nothing that opens a connection (browser, hooks) runs before every guard verified.

**Proving the tunnel without sending a packet.** `route -n get 1.1.1.1` asks the kernel
which interface traffic to the internet would leave through. Full-tunnel VPNs on macOS
route it via `utun*`. Checked once a second for up to 20 seconds; an optional
provider probe (e.g. `protonvpn status` contains "Connected") can be required too.

**Seal, don't roll back.** A failed guard never tries to restore the previous identity —
half-restoring one is how two end up live at once. It moves toward the safe state:
no ssh identities, nothing further launched. `daedalus seal` is the same move on demand,
plus quitting browsers, clearing the clipboard and sleeping the display. **The VPN is
left up** — disconnecting it in a panic exposes your real address.

**Status is re-measured, not remembered.** `daedalus status` re-runs the active
context's network and ssh checks against the machine and reports drift.

**The journal is evidence.** `journal.jsonl` is append-only and hash-chained; edits and
deletions are detected by `daedalus log --verify`. It records event names, context
names and step ids — never commands, arguments or env values.

## Wear a context for one process

```
daedalus run work -- git push
```

`run` changes nothing global. The process gets the context's env and git identity, loses
access to the shared ssh-agent, and can authenticate only with the context's own keys
(`GIT_SSH_COMMAND` with `IdentitiesOnly=yes`, `IdentityAgent=none`). If the context
requires a tunnel and there isn't one, it refuses (exit 3). The command's own exit code
is passed through.

This is the shape an agent wants: a wardrobe of scoped identities it can put on for one
command and take off, with the same guards a human gets. Which is exactly why every
context must also say **who may put it on**.

## Who may wear a context

daedalus cannot tell an agent from a person: both run as the same Unix user. So
`[agent] policy` states what must be *shown*, not who is asking: a signature from a FIDO
security key whose flags say a user was present (a touch). The proof is read from the
signature's bytes, because nothing else is trustworthy: a `.pub` file can be forged, a
key handle can have its touch requirement switched off, and `ssh-keygen -Y verify` does
not check the presence flag at all.

| `policy` | `switch` | `run` |
|---|---|---|
| `allow` | no proof | no proof: any caller, agents included |
| `touch` | key touch | key touch |
| `deny` | key touch | refused: never worn by a single process |
| `aegis` | key touch | refused until [praxis-aegis] grants exist |

`touch`, `deny` and `aegis` need `touch_key`, the path to an `sk-` key handle
(`ssh-keygen -t ed25519-sk`). Admission requires all of:
- the key **file's own header** names an `sk-` key type (the `.pub` is ignored);
- `/usr/bin/ssh-keygen` (SIP-protected), run with `SSH_SK_PROVIDER` removed so the caller
  cannot substitute the middleware, returns an `sk-` signature over a statement naming the
  door and the context;
- that signature is by the key file's own public key;
- its flags carry **user presence**.

This proves a touch on *a* security key the context names. Which keys are trusted is a
separate question; see "What it does not protect against". `seal` is never gated. `daedalus plan` shows
the admission as step 0, and the journal records the policy (never the key) on every
`RUN`, `RUN_REFUSED`, `SWITCH_BEGIN` and `SWITCH_REFUSED`.

[praxis-aegis]: https://github.com/mazze93/praxis-aegis

## Install

```
cargo install --locked --path .
daedalus init
```

`init` creates `~/.config/daedalus-switch/` (mode 700; override with `$DAEDALUS_HOME`)
and prints the one line to add to `~/.zshrc` so new shells pick up the active context:

```
[ -r ~/.config/daedalus-switch/active.env ] && . ~/.config/daedalus-switch/active.env
```

Then add one TOML file per identity to `contexts/`. Start from
[`examples/contexts/`](examples/contexts). **Real context files never belong in a
repository** — a context file is a map from an identity to its accounts.

```
daedalus check          # config, permissions, keys, journal
daedalus plan work      # read it
daedalus switch work
```

## Commands

| Command | Does | Changes the machine |
|---|---|---|
| `init` | create the config directory | creates dirs only |
| `list` | list contexts, ● marks the active one | no |
| `plan <ctx>` | print the exact switch plan | no |
| `switch <ctx>` | run the plan, verify guards | yes |
| `run <ctx> -- <cmd…>` | run one process as `<ctx>` | no |
| `status` | re-verify the active context | no |
| `check` | audit files, permissions, keys, journal | no |
| `log [n]`, `log --verify` | read / verify the journal | no |
| `seal` | panic: drop identities, quit browsers, clear clipboard, sleep display | yes |

Exit codes: `0` ok · `1` degraded, drift or audit failure · `2` usage or config error ·
`3` sealed or refused.

## Context reference

Every key is optional except `name`, `network.require_tunnel` and `agent.policy`. Unknown
keys are errors, so a typo cannot quietly switch a guard off.

| Section | Keys | Notes |
|---|---|---|
| top level | `name`, `description` | `name` must equal the file name |
| `[agent]` | `policy = "allow" \| "touch" \| "deny" \| "aegis"`, `touch_key` | no default; see "Who may wear a context" |
| `[network]` | `require_tunnel`, `connect`, `disconnect`, `verify = { argv, expect }` | commands are argv arrays, never shell strings |
| `[ssh]` | `keys` | agent is emptied, then only these load; `[]` means "no identity" |
| `[git]` | `name`, `email`, `signing_key` | applied via env, never the global git config |
| `[env]` | any `UPPER_CASE` keys | `DAEDALUS_CONTEXT`, `GIT_*` identity and `SSH_AUTH_SOCK` are reserved |
| `[terminal]` | `iterm_profile` | opens a new iTerm2 window with that profile |
| `[browser]` | `app = "safari" \| "chrome"`, `urls` (https only), `chrome_profile` | |
| `[focus]` | `shortcut` | macOS has no Focus API; make a Shortcut that sets it |
| `[filesystem]` | `private` | this context's own folders: hidden while others are active, never indexed |
| `[hooks]` | `on_enter`, `on_leave` | argv arrays; placeholders `{context}`, `{home}` |

## What it does not protect against

Stated plainly, because a privacy tool that overclaims is worse than none:

- **Hidden folders are cosmetic.** `chflags hidden` keeps them out of Finder, not out of
  reach. Real separation needs encrypted volumes per context (not implemented).
- **Browsers share state.** Safari has no profile isolation here; Chrome profiles are
  separate directories but the same binary and the same machine fingerprint.
- **The tunnel check proves routing, not anonymity.** It cannot see DNS leaks, WebRTC,
  or an app that binds to a physical interface.
- **The journal cannot detect truncation of its end** without an external anchor;
  `daedalus check` prints the head hash so you can keep one elsewhere.
- **The agent policy binds only callers that go through daedalus.** A process running
  as you can edit its context file, or use a key file directly with `ssh -i`. The
  boundary that survives this is hardware: make the context's own ssh and signing keys
  `sk-` keys too, so every push and signature needs a touch whatever the caller. Keep
  agents from editing `~/.config/daedalus-switch/` (e.g. Claude Code `deny` rules).
- **A touch proves presence, not intent.** The key blinks for any request; it does not
  say which program asked. Signatures made without a touch (a key minted with
  `-O no-touch-required`, or a handle whose flag was cleared) carry no user-present bit and
  are refused.
- **macOS only.** It uses `route`, `chflags`, `osascript`, `shortcuts` and `pmset`.

## Security

**2026-12-09: touch gate bypass, fixed in 0.3.1.** From 0.3.0 (`275892a`) until the fix, a
`touch` admission accepted any key whose `.pub` file *claimed* an `sk-` type, and accepted
any signature `ssh-keygen` printed. A process running as the user could put an ordinary key
beside a forged `.pub` and wear a `touch` context with no security key and no touch, and
the journal and `daedalus check` recorded it as a valid touch. 0.3.1 reads the key type
from the key file, requires the signature to be by that key with the user-present flag set,
and strips `SSH_SK_PROVIDER`. No release was published; anyone running a build of `main`
between those commits should update.

## Development

```
cargo test             # 38 tests; no test touches the machine
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

All side effects go through the `System` trait (`src/system.rs`): `Host` is the real
Mac, `Fake` records calls and answers from a script. The safety properties — an
unverified tunnel never opens the browser or loads keys; argv never reaches the journal
— are tests in `src/engine.rs`.

## License

Dual-licensed: [AGPL-3.0-only](LICENSE) **or** a commercial license from the copyright
holder. See [LICENSING.md](LICENSING.md) for the terms, the earlier Apache-2.0 versions
(up to `275892a`) and the rules for contributions.

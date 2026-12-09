# Ledger — daedalus-switch Rust rewrite (2026-12-09)

Decisions taken during the rewrite. The `/dwtw` sign-off covers entries from 08:07Z onward.
Format: `time DECISION — WHY — UNDO — STATE`.

- 07:25Z DECISION rewrite in Rust instead of fixing the zsh — WHY the shell had no state model: the config reader returned empty for every key, the VPN step treated an empty server as success, two scripts failed `zsh -n`, nothing was testable — UNDO the shell is in history before 48823a6 — STATE done
- 07:28Z DECISION purge identity-linking configs and strings from all history, force-push both branches (mazze approved force-push) — WHY the repo is public and `config/` linked identities — UNDO `~/Projects/inbox/2026-12-09/daedalus-switch-pre-purge-2026-12-09.bundle` (contains the sensitive data; local only) — STATE done; `refs/pull/1/head` and 1 fork still point at old commits (needs mazze/GitHub Support)
- 07:30Z DECISION config root `~/.config/daedalus-switch`, not `~/.daedalus` — WHY `~/.daedalus` holds the cert-audit-renewal install — UNDO `$DAEDALUS_HOME` overrides — STATE done
- 07:30Z DECISION guard/comfort tiers; guard failure seals (empty agent, skip rest), never rolls back — WHY Mission Control go/no-go and abort modes: move toward the safe state, not the previous one — UNDO n/a (core design) — STATE done
- 07:30Z DECISION prove the tunnel with `route -n get 1.1.1.1` → `utun*` — WHY local, sends no packet, no third-party IP-echo service (no-telemetry rule) — UNDO a context can add or replace with `network.verify` — STATE done; observed `utun6` on this machine
- 07:30Z DECISION `seal` leaves the VPN up — WHY the old emergency-kill disconnected it, exposing the real address in exactly the moment it mattered — UNDO a user can add a disconnect hook — STATE done
- 07:30Z DECISION drop fake features: iTerm "profile switch" (opened default profile), Focus via settings pane, `lsregister -kill` as "clear recent files", `mdutil -i off` on directories — WHY each claimed something it did not do; replaced by `create window with profile`, Shortcuts, nothing, `.metadata_never_index` — UNDO history — STATE done
- 08:10Z DECISION add `daedalus run <ctx> -- cmd` (process-scoped identity) and `[git]` — WHY mazze asked whether Claude could use this; an agent needs per-command identity, not a machine switch. Same guard applies as a precondition — UNDO revert the commit adding it — STATE done; smoke-tested: env injected, agent socket removed, refusal exit 3, exit-code passthrough
- 08:12Z DECISION restore CI as Rust fmt/clippy/test on macos-latest with no third-party actions — WHY the previous workflow was removed because ShellCheck cannot lint zsh; that cause is gone. MAX posture → no third-party actions — UNDO delete `.github/workflows/ci.yml` — STATE done; first run on 991b8e7 succeeded
- 08:20Z DECISION design walkthrough as a page in `docs/design/runway.html`, published as a private artifact — WHY mazze asked for an artifact that walks through the design; the repo copy keeps it versioned with the code it describes. Metaphor from the project's own name (Daedalus, flight) and the go/no-go lineage; palette from the repo's social card — UNDO `git rm docs/design/runway.html`; delete the artifact from claude.ai — STATE done
- 08:20Z DECISION chain demo shows only the edited record as broken, later ones "not reached" — WHY first draft claimed "every link after it breaks"; verify actually stops at the first mismatch, and later records only break if an attacker rewrites them — UNDO n/a (correctness) — STATE done
- 08:12Z DECISION rustfmt width 120 — WHY matches how the code was written; one consistent gate — UNDO delete `rustfmt.toml`, `cargo fmt` — STATE done

## Phase 1 — who may wear a context (praxis-aegis integration), mazze go-ahead 13:39Z

Not under `/dwtw`: that sign-off covered the rewrite only. Phases 2–4 (aegis backend
`run_as_context`, real T3 approval as a hardware signature over the request hash, `switch`
opening and `seal` revoking aegis sessions) are designed, not started.

- 13:45Z DECISION `[agent] policy` is required, no default — WHY same reasoning as `require_tunnel`: the stance on agents must be a choice in every file — UNDO give it `#[serde(default)]` = allow — STATE done
- 13:45Z DECISION policy states what must be *shown* (a hardware-key touch), not who is asking — WHY an agent and mazze are the same Unix user; caller detection (TTY, env) is forgeable and would be a decorative gate — UNDO n/a (design) — STATE done
- 13:45Z DECISION added `allow` beyond the proposed `deny | aegis | touch` — WHY without it no context could be worn by an agent before phase 2, and `check` warns on every `allow` — UNDO remove the variant — STATE done
- 13:45Z DECISION `deny` and `aegis` also gate `switch` with a touch — WHY otherwise an agent refused at `run` simply calls `switch` — UNDO change the match in `plan::admission` — STATE done
- 13:45Z DECISION `aegis` fails closed for `run` until phase 2 — WHY declaring the intent now must not open anything — UNDO n/a — STATE done
- 13:45Z DECISION proof = `/usr/bin/ssh-keygen -Y sign` over stdin, after the `.pub` is checked to be `sk-`; signature not kept or verified — WHY a FIDO key will not sign without presence; absolute SIP path; an ordinary key would sign silently. Limit: `-O no-touch-required` keys are invisible in `.pub` (documented) — UNDO n/a — STATE done; refusal paths smoke-tested; a real touch is untested (no sk key in the sandbox)
- 13:45Z DECISION `System::exec_input` added for stdin — WHY signing needs a message; a file would need a remove op and leave residue — UNDO revert — STATE done

## Licensing, mazze request 13:40Z ("the more protected dual license")

- 13:50Z DECISION AGPL-3.0-only OR commercial (LicenseRef-Commercial), replacing Apache-2.0 — WHY "more protected" = copyleft with a paid exception only the holder can grant; MIT OR Apache-2.0 is the permissive dual. `-only` keeps future license versions in mazze's hands. Sole human author verified (`git log`); all 30 deps MIT/Apache/Unlicense/Unicode-3.0, compatible with AGPL — UNDO revert the commit; Apache grants up to 275892a stand regardless — STATE done
- 13:50Z DECISION full AGPL text in `LICENSE` (canonical gnu.org text, 661 lines / 34523 bytes, sha256 0d96a4ff…abcb0), terms in `LICENSING.md` — WHY GitHub detects the license from `LICENSE`; the commercial license is a separate signed agreement, so no commercial terms were drafted — UNDO n/a — STATE done
- 13:50Z DECISION outside PRs need a written contributor agreement — WHY dual licensing requires the holder to own every line; DCO does not grant relicensing — UNDO edit LICENSING.md — STATE done; no CLA text exists yet

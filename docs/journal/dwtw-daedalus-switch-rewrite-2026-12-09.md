# dwtw report — daedalus-switch rewrite — 2026-12-09

## 1. Verdict

Landed. daedalus-switch is now a Rust CLI whose switches succeed only when the network and ssh
postconditions verify, with a process-scoped `run` mode, green CI and a published design walkthrough;
the identity-linking history is purged from both branches but is still reachable through one PR ref
and one fork that only mazze or GitHub can remove.

## 2. Landed

| Item | Proof |
|---|---|
| CLAUDE.md audit of the shell version | commit be1956a (rewritten SHA of 8eadfc5), pushed |
| History purge: `config/` and identity strings removed from all 13 commits | scan over all rewritten refs: 0 content hits, 0 message hits, 0 `config/` commits; force-push `8eadfc5…be1956a` main, `4d0a163…5cb98d7` claude/fix-codeql-and-status-badge |
| Rust core: config, plan, engine, system, journal, state, check | commit 48823a6; 22 tests |
| `daedalus run`, `[git]`, legacy shell removed, CI, docs | commit 991b8e7; fmt clean, clippy `-D warnings` clean, 24/24 tests; CI run on 991b8e7 succeeded |
| Smoke tests (sandbox `DAEDALUS_HOME` under `target/`) | `run home` injected env and removed `SSH_AUTH_SOCK`; `run work` refused exit 3; exit 7 passed through; `log --verify` chain intact; misspelled guard key rejected exit 2 |
| Design walkthrough | `docs/design/runway.html`; private artifact https://claude.ai/artifact/3HWLR65NsWdPrhMyQTN9aC; rendered locally in Chrome at 1280px with no console errors |

## 3. Decisions taken under authority

See `docs/journal/LEDGER.md` for every entry with reason and undo. The load-bearing ones:

- Guards seal, never roll back — undo: none needed, it is the core design.
- Tunnel proven by `route -n get 1.1.1.1` → `utun*` — undo: contexts can add `network.verify`.
- `seal` leaves the VPN up — undo: add a disconnect hook.
- Config root `~/.config/daedalus-switch` — undo: `$DAEDALUS_HOME`.
- `run` added under the sign-off after mazze asked whether Claude could use the tool — undo: revert 991b8e7's `run` hunks.
- CI with no third-party actions (MAX posture) — undo: delete `.github/workflows/ci.yml`.

## 4. Corrections

- Said the VPN empty-server branch was at `bin/_vpn.sh:22-26`; it was `41-45` (corrected in the session).
- mazze's note said I had covered "flight controllers and challengers"; I had not named them. The
  connection is real (go/no-go poll → guard tier; Challenger and normalization of deviance → the shell's
  accumulated `|| true`; abort modes → seal) and is now written into the walkthrough.
- First draft of the walkthrough claimed an edited journal record breaks "every link after it". Verify
  stops at the first mismatch; corrected before publishing.

## 5. Failed / outstanding

- `switch` and `seal` have never run on a real machine. Both are covered by engine tests against the
  fake system only. Needs a real context and mazze present.
- `protonvpn` CLI is not installed here; the example `verify` probe would refuse every `work` run.
- The tunnel check assumes a full-tunnel VPN; split-tunnel setups will read as no-go.
- `WORKSPACE.md` row for daedalus-switch still says "Identity/context switcher (VPN·terminal·browser·fs)";
  accurate, but does not mention the Rust rewrite or the `~/.config` root (container repo, separate commit).

## 6. Needs mazze

1. Make the repo private (Settings → General → Change visibility). Old commits stay reachable while it is public.
2. Ask GitHub Support to remove `refs/pull/1/head` (still at old 4d0a163) and garbage-collect cached
   commits for the repo.
3. Decide about the one fork: it holds its own copy of the old history; only its owner or GitHub can remove it.
4. Keep the pre-purge bundle local: `~/Projects/inbox/2026-12-09/daedalus-switch-pre-purge-2026-12-09.bundle`
   contains the sensitive data. Delete it once you no longer need the undo.
5. First real switch: write real contexts in `~/.config/daedalus-switch/contexts/`, run `daedalus check`,
   read `daedalus plan <ctx>`, then `switch` while watching.

## 7. Undo

- Rust rewrite: `git revert 991b8e7 48823a6` (restores the shell, which does not run).
- History purge: clone the bundle above and force-push its `main` — this republishes the sensitive data; don't.
- Artifact: delete from claude.ai; repo copy: `git rm docs/design/runway.html`.

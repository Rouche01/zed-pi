# Port exclusively to the Pi extension

> **Decision (2026-12-25): port not taken — adopt `pi-rewind`.**
>
> The Zed half is dead (see below: Zed removed extension-provided slash commands, and the registry
> rejects the `zed-` id), so the shared-contract reason for this project is gone. What remains is a
> generic per-turn snapshot/undo extension, and that space is already served by `pi-rewind`
> (0.5.1, ~125★): checkpoints, `/rewind` picker with diff preview + confirm, before-restore safety
> checkpoint, redo stack, conversation rewind, `/fork`/`/tree` integration, pruning. Porting would
> produce a strict subset of it.
>
> The one invariant worth keeping is `pi-rewind`'s gap: our restore never touches the real git index
> (it computes a restore/delete plan and writes only those paths); `pi-rewind` restores with
> `read-tree --reset -u`, which moves the index and rewrites staged work. **That should be raised
> upstream** (index-preserving restore option / warn when the index has staged changes) rather than
> maintained as a fork.
>
> Consequences: no port of `/pi-mark`, `/pi-revert`, `/pi-revert-all`, `/pi-context`; `zed-pi` stays
> published as-is on npm and GitHub (`v0.1.2`) — do not unpublish, `npm deprecate zed-pi` once
> `pi-rewind` is the daily driver. The only live follow-up from this pair of plans is
> [the `pi-acp` rewind plan](./pi-acp-rewind.md). The rest of this document is kept as the analysis
> that led to the decision.

## Goal

Make this repository a single, editor-agnostic Pi package. Every user-facing command lives in the
Pi extension and reaches any ACP client (Zed included) through `pi-acp`. Retire the Rust/WASM Zed
extension, which no longer works on current Zed and cannot be published to the Zed registry.

## What exists today

### The Pi half (works)

- `pi/extensions/pi-snapshots.ts` registers `/snapshots` and `/undo-turn [n|#id]`.
  Lazy snapshot at the first mutating tool call (`edit`/`write`/`bash`) of a turn, keyed to the
  user-message entry id; a safety snapshot is taken before every restore; `ctx.ui.confirm`
  renders as a Zed permission dialog and `ctx.ui.notify` as chat text through `pi-acp`.
- `pi/lib/core.ts` + `pi/lib/git.ts`: snapshot/restore machinery; refs
  `refs/pi/snapshots/<nnnn>` + metadata blob `refs/pi/meta`.
- Tests: `pi/test/*.test.ts` (38, Node 24 runs the TypeScript directly), including
  `fixtures.test.ts` over `fixtures/cases.json`.
- Contract doc: `docs/snapshot-format.md` (ref namespace, snapshot recipe, metadata schema).

### The Zed half (dead surface)

- `src/lib.rs`: `run_pi_context`, `run_pi_mark`, `run_pi_revert`, `run_pi_revert_all`, plus
  `src/snapshot.rs`, `src/changes.rs`, `src/fixture_tests.rs` (43 Rust tests).
- `extension.toml`: `id = "zed-pi"`, four `[slash_commands.*]`, one capability
  `process:exec … git`; `Cargo.toml` (cdylib), `Cargo.lock`.
- **Dead**: Zed removed extension-provided slash commands from the runtime
  (`docs/src/extensions/slash-commands.md` now redirects to `mcp-extensions`;
  `crates/extension_api` still exports `run-slash-command` but nothing calls it). The packaging
  CLI rejects any manifest with non-empty `slash_commands` (`SlashCommandsDeprecated`), and the
  registry validator rejects ids starting with `zed-`. There is no extension UI API left
  (no status bar, palette, editor action, notifications, panel hooks).

### Release and CI (all working)

- `.github/workflows/release.yml` on tag `v*`: version check over `extension.toml`,
  `Cargo.toml`, `pi/package.json` (+ `Cargo.lock`, `--locked`), Rust gate, `wasm32-wasip2`
  release build, npm publish via trusted publishing (OIDC, no token), GitHub Release.
- `.github/workflows/ci.yml`: `check` (Rust) + `pi-extension` (Node) jobs.
- npm: `zed-pi@0.1.1` (manual bootstrap), `zed-pi@0.1.2` (OIDC, provenance). A `0.0.0-stage`
  placeholder version exists on npm from the trusted-publisher setup.
- GitHub Releases: `v0.1.1`, `v0.1.2` (notes generated).

### Prior art (searched 2026-12-24)

Many Pi extensions already do per-turn worktree snapshot + undo. Strongest:

| Package | What it does | Where it differs from us |
|---|---|---|
| `pi-rewind` (arpagon, 0.5.1, ~125★) | Post-turn checkpoints as commits under `refs/pi-checkpoints/*`; `/rewind` picker → diff preview → confirm → restore; before-restore safety checkpoint; redo stack; conversation rewind; `/fork`/`/tree` integration; prunes old refs | Moves the index (`read-tree --reset -u`); no `/snapshots`; no shared refs/meta blob; no id-arg command |
| `pi-rewind-hook` (nicobailon, 1.8.9, ~183★) | Snapshots at user-prompt boundary and every `turn_end`, single ref `refs/pi-rewind/store`, restore offers on `/fork` and `/tree` | No standalone undo command; no shared format |
| `pi-undo-redo`, `pi-workspace-history`, `@davideasden/pi-undo`, `@ahm3tj4f/pi-undo`, `pi-rewind` | Shadow repo / private store outside the project; `/undo`, `/redo`, `/diff`; some restore the conversation too | No project refs at all; own formats |
| `checkpoint-pi`, `@bacnh85/pi-checkpoint`, `@tduyng/pi-rewind` | Ref-based snapshots, restore on `/fork` or `/tree`; `@bacnh85` skips when `ctx.hasUI === false` (so never works under `pi-acp`) | No `/snapshots`, no `/undo-turn [n\|#id]` UX |
| Pi shipped `examples/extensions/git-checkpoint.ts` | ~55-line demo: `git stash create` per turn, restore only on `/fork`, in-memory map cleared on settle | Untracked files not captured, no command, no preview/safety snapshot |

No published extension matches zed-pi's exact contract: project git refs under
`refs/pi/snapshots/<nnnn>` plus a `refs/pi/meta` JSON blob readable by an external editor
extension, `/snapshots`, `/undo-turn [n|#id]` with preview + confirm + safety snapshot id, a lazy
pre-mutation snapshot, and a restore that never touches the real index.

**Important**: the shared-contract differentiator disappears the moment the Zed half is retired.
After the port we are a narrow subset of `pi-rewind` (no redo, no conversation rewind, no pruning).

## Approach

### Phase 0 — decide whether to port at all

Compare porting with adopting `pi-rewind` as the snapshot extension. Adopting costs nothing and
covers more. Port only if one of the invariants matters:

- restore never touches the real index and restores snapshot state, not `HEAD`;
- explicit id-argument commands (`/undo-turn #0004`, `/pi-revert 0003 confirm`) and a plain
  `/snapshots` list;
- refs readable by plain `git` under a documented namespace (`docs/snapshot-format.md`);
- lazy pre-mutation snapshot (no refs for read-only turns).

If the answer is "adopt", this plan shrinks to: delete the Rust half and simplify CI/release, and
keep the repo as the Pi package only.

### Phase 1 — port the remaining commands into the Pi extension

- `/pi-mark` — snapshot the worktree now, print the id (manual baseline before letting Pi run).
- `/pi-revert [<id>] [confirm]` — preview restore/delete list for any snapshot id (including
  safety snapshots), apply only on `confirm` (or `ctx.ui.confirm`), take a safety snapshot first,
  refuse when no snapshot exists.
- `/pi-revert-all [confirm]` — HEAD-relative revert of every uncommitted path
  (`git restore --staged --worktree` + `git clean -f -d`), preview first.
- `/pi-context` — read `.pi/prompts/zed-pi.md` (or `.pi/prompts/context.md`,
  `.pi/zed-pi-context.md`) and put the text into the conversation. **Semantics change**: it can no
  longer insert into a Zed editor buffer (no such API any more).
- Reuse `pi/lib/core.ts` and `pi/lib/git.ts`; never gate on `ctx.hasUI` or project trust (RPC
  mode under `pi-acp` cannot answer the trust prompt — see `docs/snapshot-format.md`).
- Port the Rust fixture expectations to TS: `fixtures/cases.json` is already consumed by
  `pi/test/fixtures.test.ts`; make sure the new commands are asserted against it.

### Phase 2 — remove the Rust half

- Delete `src/`, `extension.toml`, `Cargo.toml`, `Cargo.lock` (git history and the `v0.1.x` tags
  keep the old tree; no need to park a branch).
- `ci.yml`: drop the `check` job, keep the Node tests.
- `release.yml`: drop the `wasm32-wasip2` target/build step and the `extension.toml`/`Cargo.toml`
  version checks; the only version becomes `pi/package.json` (plus the `Cargo.lock`-style check
  goes away). npm publish + GitHub Release stay.
- `AGENTS.md`, `Makefile`, `README.md`: remove the cargo gates and the Zed-extension sections;
  `docs/snapshot-format.md` stays as the internal contract.
- Optional housekeeping: `npm deprecate zed-pi@0.0.0-stage` or leave it.

### Phase 3 — verify

- `node --test pi/test/*.test.ts`, `npm pack --dry-run` (5 files, 8.6 kB).
- Manual: a terminal `pi` session and a Zed session through `pi-acp` — each ported command appears
  in the `/` menu and works; confirm dialog renders.
- `pi install npm:zed-pi` still resolves.

## Open decisions

- **Port vs adopt `pi-rewind`** (Phase 0) — the largest decision in this plan.
- **Which commands survive the port**: `/pi-mark` and `/pi-revert` are the useful increment;
  `/pi-revert-all` is a blunt `HEAD` reset (`git restore`/`git clean` covers it); `/pi-context`
  loses its editor behaviour.
- **Naming**: the package is `zed-pi` and the repo is `zed-pi`; once the package is editor-agnostic
  the name names the editor rather than the tool. Renaming is cheap now (npm: deprecate `zed-pi`
  and publish under a new name; GitHub rename keeps redirects) and expensive later.
- **Keep `docs/snapshot-format.md` and the `refs/pi/*` namespace** — keeping them keeps the
  fixtures and the plain-git inspectability; renaming them would break `v0.1.x` snapshots.

## Guardrails

- Do not change the snapshot format or ref namespace during the port (the fixtures assert it).
- No new dependencies; Node 24 runs the TypeScript tests directly.
- One version file after the port; the release stays tag-triggered with the same gates.
- Show the diff and wait for approval before committing; run the gate before saying a step is done.

## Todos

- [x] Decide port vs adopt `pi-rewind` — adopted (2026-12-25); the remaining todos below are not
      taken.
- [ ] ~~Add `/pi-mark`, `/pi-revert`, `/pi-revert-all`, `/pi-context` to the Pi extension + tests.~~
- [ ] Remove the Rust half; simplify `ci.yml`, `release.yml`, `AGENTS.md`, `Makefile`.
- [ ] Update `README.md` (Pi-only install and commands; drop the Zed-extension sections).
- [ ] Verify in terminal `pi` and in Zed via `pi-acp`; `npm pack --dry-run`.
- [ ] Commit / PR only after review.

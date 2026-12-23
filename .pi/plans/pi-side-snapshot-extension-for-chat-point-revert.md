# Pi-Side Snapshot Extension for Chat-Point Revert

## Goal

Add a TypeScript Pi extension that snapshots the worktree before each mutating turn and ties every snapshot to a chat entry, so a user can revert the worktree to any message turn — by picking the turn in `/pi-revert` from Zed, or by running the Pi-side `/undo-turn` command right inside Zed's agent panel.

## What exists today

The revert machinery is complete on the Zed side (branch `feat/pi-revert`, 3 commits, 31 tests). What it lacks is any knowledge of *which* chat point a snapshot belongs to.

- `src/lib.rs`
  - `run_pi_mark` → `snapshot_worktree`: `read-tree --empty` → `add -A -- <scope>` → `write-tree` through a throwaway index at `snapshot_index_path(repo)` (`<gitdir>/pi-snapshot-index`), then `git update-ref refs/pi/snapshots/<id> <tree>`. The real index and `git status` are never touched.
  - `run_pi_revert` → `snapshot_entries` (`ls-tree -r -z`) vs `worktree_entries` (`ls-files -s -z`), `diff_snapshots` → `SnapshotDiff { restore, delete }`, then `apply_snapshot_revert` (`git restore --source <tree> --worktree` plus `git rm -f` / `git clean -f -d` for created files).
  - `run_pi_revert_all` → the HEAD-relative path: `list_changes` + `plan_revert` + `apply_revert_plan` from `src/changes.rs`.
  - `discover_repo` → `Repo { toplevel, scope, git_dir }` using `rev-parse --show-toplevel`, `--show-prefix`, `--absolute-git-dir`; `CONFIRM_ARG = "confirm"`; `complete_slash_command_argument` returns the `confirm` completion.
- `src/snapshot.rs` — pure: `SNAPSHOT_REF_PREFIX`, `FileEntry`, `SnapshotDiff`, `parse_ls_tree`, `parse_ls_files`, `diff_snapshots(snapshot, current, scope)`, `next_snapshot_id`, `latest_snapshot_id`, `snapshot_ref`.
- `extension.toml` — `pi-context`, `pi-mark`, `pi-revert`, `pi-revert-all`; single capability `process:exec` for `git`.

Verified on this machine (todo 1):

- **pi-acp 0.0.36 loads Pi extensions**: it spawns `pi --mode rpc --no-themes` with no `--no-extensions`, RPC mode is a first-class extension mode, and pi-acp publishes Pi's `get_commands` output to Zed via `available_commands_update`.
- **Project-local extensions do not load under pi-acp**: RPC cannot answer the trust prompt, `defaultProjectTrust` is unset (`ask`), and there is no `~/.pi/agent/trust.json`. The Pi package must therefore be installed **user-level** (`pi install …`).
- **ACP `session/fork` does not exist on either side**: pi-acp advertises only `sessionCapabilities { list, close, delete }`; Zed 1.33.0's ACP client knows `session/new|load|list|delete` and has no `session/fork`. Even the protocol's fork request carries no message/entry parameter. A per-message rewind icon is upstream work in two projects.
- **Pi-side UI works in Zed**: pi-acp translates `ctx.ui.confirm` / `ctx.ui.select` into ACP `session/request_permission` (Zed renders it as a permission dialog with buttons), and `ctx.ui.notify` into an agent message chunk.

## Proposed change and why

Pi's extension API supplies what the Zed side cannot see: `turn_start` / `turn_end`, `tool_call`, `ctx.sessionManager` (`getSessionId`, `getLeafId`, `getBranch`), `pi.exec`, `pi.registerCommand`, and `ctx.ui`. Pi already ships `examples/extensions/git-checkpoint.ts`, which snapshots per turn keyed by session entry id — the same pattern.

| Side | Sees | Does |
| --- | --- | --- |
| Pi extension (TypeScript) | turns, tool calls, session/entry ids, timestamps, message text | snapshots per turn into git, records metadata, serves `/undo-turn` |
| Zed extension (Rust) | paths, git state, metadata ref | `/pi-revert` id selection, preview, `confirm`, restore/delete |

Snapshot timing is lazy: `turn_start` arms a turn, and the snapshot is taken at the first `tool_call` for a mutating tool (`edit`, `write`, `bash`) *before* that call runs. Read-only turns create no refs, and huge repos are only hashed on turns that actually change files.

Metadata lives in git, not on disk (the Rust side has no write API; a blob at a ref is readable from any worktree via `git cat-file blob`). One entry per mark: `{ sessionId, entryId, turnIndex, timestamp, ref, scope, preview }`, where `entryId` is the user-message entry that started the turn and `preview` is the first ~60 characters of that message, so turns can be labelled instead of numbered.

### Reverting to a message turn: two reliable paths, no fork dependency

**Path A — Pi-side `/undo-turn`, appearing in Zed's own `/` menu.** `pi.registerCommand("undo-turn", { description, handler })` makes Pi report the command through `get_commands`, which pi-acp forwards to Zed as `available_commands_update`; Zed lists it in the agent panel slash menu next to its own commands. Inside the handler the extension resolves the target turn (`/undo-turn` = latest; `/undo-turn <n|id>` = that turn), computes the same snapshot diff the Rust side computes, and asks for approval with `ctx.ui.confirm` (rendered by Zed as a permission dialog through `session/request_permission`). On approval it restores from the snapshot via `pi.exec("git", …)` using the same recipe, after taking a safety snapshot of the current worktree. `ctx.ui.notify` reports the result in the transcript. This needs no changes to Zed or pi-acp.

**Path B — Zed-side `/pi-revert` selection.** `complete_slash_command_argument` already returns entries; populate them from the metadata ref with turn labels (`2 turns ago · 14:32 · "fix the revert bug"`), so picking a turn inserts the snapshot id, the existing preview shows restore/delete lines, and `confirm` applies. This is the path that still works when the Pi extension is not loaded and it reuses the tested Rust code.

Names stay distinct so Zed's slash menu does not show duplicates: Pi-side `/undo-turn` and `/snapshots`; Zed-side `/pi-revert`, `/pi-revert-all`, `/pi-mark`.

Safety, on both paths: every revert first records the current worktree as a new ref, so a revert can itself be undone; the preview always lists every restore/delete before anything is written.

### Repo placement: same repo, sub-package

```
zed-pi/
├── extension.toml           unchanged
├── src/                     Rust: changes.rs, snapshot.rs, lib.rs
├── package.json             Pi manifest → ./pi/extensions/pi-snapshots.ts
├── pi/
│   ├── package.json         name: zed-pi-snapshots, peerDependencies only
│   ├── extensions/pi-snapshots.ts
│   └── test/
├── docs/snapshot-format.md  shared contract
└── fixtures/                scratch repos both implementations test against
```

Why not a separate repo: both halves share one contract (ref namespace, snapshot recipe, metadata schema, entry-id labels) and one release; splitting would duplicate contract docs or need a third package and would let the two drift. A root `package.json` with a `pi` manifest lets `pi install git:github.com/Rouche01/zed-pi@v0.1.0` work without npm publication, and user-level installation is required anyway because project-local extensions do not load under pi-acp. Accepted cost: polyglot repo, and the `zed-pi` name underselling the Pi package.

## Fit and constraints

- Reuse the exact invariants `src/snapshot.rs` already enforces: `-z` parsers, scope from `git rev-parse --show-prefix`, gitlinks skipped, zero-padded refs under `refs/pi/snapshots/`.
- Pi snapshot creation and restore must use the same recipe through the throwaway `GIT_INDEX_FILE`; since `pi.exec` has no `env` option, invoke `sh -c 'GIT_INDEX_FILE=<gitdir>/pi-snapshot-index git …'`.
- `/pi-revert` keeps its refusal when no snapshot exists and keeps preview-then-`confirm` for every target, including ids chosen from completions.
- `/undo-turn` must go through `ctx.ui.confirm` before writing anything; no silent restore path anywhere.
- `extension.toml` command ids and `run_pi_revert_all` behaviour are out of scope; only `/pi-revert` gains an id argument and richer completions.
- The Pi extension must be opt-out (`--no-pi-snapshots`), skip when not in a git repository, and must never touch ignored files or the real index. It reads no project-local configuration, and Pi cannot grant project trust in RPC mode, so a `ctx.isProjectTrusted()` gate would silently disable snapshots under pi-acp (see `docs/snapshot-format.md`).

## Risks and edge cases

- **Trust/installation**: if the package is installed project-locally it silently won't load under pi-acp. Mitigation: README makes user-level installation the documented path, and `/snapshots` / the absence of `/undo-turn` makes a missing install obvious.
- **`ctx.ui.select` rendering**: pi-acp maps select options to permission options rendered as buttons in Zed, which gets cramped with many turns. Use `confirm` for the default "revert the latest turn?" and accept an explicit `<n|id>` argument rather than a long selector.
- **Two implementations of one recipe** (Rust and TypeScript) can drift. Mitigated by the written contract plus fixture tests running both against identical scratch repos.
- **Cost per turn** on large repos: bounded by lazy snapshotting; restricting to paths a tool touches is a later refinement.
- **`preview` stores user message text in git objects**: not private beyond the repository, and capped at ~60 characters. Documented in the metadata schema.
- **Open questions to settle first:** git-install via root Pi manifest vs npm publish; keep all snapshots vs a retention window; whether `/undo-turn` and Zed-side `/pi-revert` should share the exact same preview text (recommended, one `format_diff` in each language tested against one fixture).

## Deferred: upstream wishes

- Zed: per-message rewind for ACP sessions (rendering a control on user messages) plus ACP `session/fork` client support.
- pi-acp: advertise `sessionCapabilities.fork` and implement `unstable_forkSession`, with an entry-point parameter so a fork can target a specific message.
- Once both land, the existing `session_before_fork` → restore-nearest-snapshot-by-`entryId` hook (as in Pi's `git-checkpoint` example) becomes a one-click path; nothing in the metadata schema above blocks it, because `entryId` is already recorded.

## Todos

- [x] Run the runtime spike: install a logging Pi extension user-level, open a thread in Zed via pi-acp, and confirm `turn_start`/`tool_call` fire and that a Pi extension command plus `ctx.ui.confirm` appear in Zed's UI; record results.
- [x] Write `docs/snapshot-format.md` defining `refs/pi/snapshots/*`, the snapshot and restore recipes, and the metadata blob-ref schema (`sessionId`, `entryId`, `turnIndex`, `timestamp`, `ref`, `scope`, `preview`).
- [x] Restructure the repo for two artifacts: `pi/` package, root `package.json` Pi manifest, `.gitignore` entries, a TypeScript CI job beside the Rust checks, and user-level install instructions.
- [x] Implement `pi/extensions/pi-snapshots.ts`: lazy snapshot before the first mutating tool call, metadata blob ref keyed by the turn's user-message `entryId` with `preview`, trust/opt-in handling, `/snapshots` listing, and `/undo-turn [n|id]` with `ctx.ui.confirm`, safety snapshot, and restore via the shared recipe.
- [x] Extend `/pi-revert` in `src/lib.rs` to accept a snapshot id, populate `complete_slash_command_argument` from the metadata ref with turn labels, and take a pre-restore safety snapshot before applying.
- [x] Add fixture tests running the Rust and TypeScript implementations against the same scratch repos, asserting identical trees, diffs, preview text, and post-revert `git status`.
- [x] Update `README.md` for the two install paths, both revert paths (`/undo-turn` in the agent panel, `/pi-revert` in Zed), the safety-snapshot guarantee, and the deferred upstream wishes; then tag one release covering both artifacts.

## Verification results (todo 1, done)

Spike: a temporary user-level extension logged events and registered `/spike-undo` (which calls `ctx.ui.confirm`), driven by a throwaway ACP client over stdio against pi-acp 0.0.36 in a scratch repo. Artifacts removed afterwards.

- `pi-acp 0.0.36` spawns `pi --mode rpc --no-themes`; the user-level extension loaded (`session_start` logged `mode: "rpc"`, `hasUI: true`, a session id and a leaf id).
- Runtime capabilities: `sessionCapabilities: { list, close, delete }` — no `fork`, confirming the static finding.
- Events on a one-turn prompt that read a file: `turn_start` (`turnIndex: 0`, `timestamp` in epoch ms, `leafId: 8bb3e7c8` = the user-message entry), `tool_call` (`toolName: "read"`, `toolCallId`, `leafId: c101bf0d` = the assistant entry), `turn_end` (`outcome: "completed"`). Entry ids are 8-hex strings; the id observed at `turn_start` is the one to record in metadata.
- Extension commands are advertised: `available_commands_update` contained `spike-undo` alongside the built-in commands.
- Command round-trip: prompting `/spike-undo` ran the handler, and `ctx.ui.confirm("Revert the last turn?", …)` produced a `session/request_permission` request with `yes`/`no` options and the confirm title as the tool-call title; answering `yes` logged `confirmed: true`, and `ctx.ui.notify` arrived as an `agent_message_chunk` (`spike: confirmed`).
- Not exercised: Zed's visual rendering of the command list and permission dialog (no UI automation available here). Both ride standard ACP (`available_commands_update`, `session/request_permission`) that the installed Zed 1.33.0 implements.

# zed-pi

Two extensions, one contract, for using the [Pi coding agent](https://github.com/earendil-works/pi) inside Zed:

- **Zed extension** (Rust/WASM): `/pi-context` inserts project context, `/pi-mark` snapshots the worktree, and `/pi-revert` / `/pi-revert-all` revert with a preview before anything is destroyed.
- **Pi extension** (TypeScript package): takes an automatic worktree snapshot before every turn that edits files and ties it to the user message that started the turn, lists snapshots with `/snapshots`, and reverts with `/undo-turn` right from Zed's agent panel.

Both halves read and write the same git artefacts defined in [`docs/snapshot-format.md`](./docs/snapshot-format.md): snapshot trees under `refs/pi/snapshots/<nnnn>` and an optional metadata blob at `refs/pi/meta`. Neither half requires the other — the Zed extension also works with manual `/pi-mark` snapshots — but together they give you automatic per-turn snapshots and two revert paths.

`zed-pi` does **not** replace the ACP bridge. It works alongside [`pi-acp`](https://github.com/svkozak/pi-acp), which already connects Zed's agent panel to Pi over the [Agent Client Protocol](https://agentclientprotocol.com/overview/introduction).

## Prerequisites

- [Zed](https://zed.dev) with external agent support.
- [Pi](https://github.com/earendil-works/pi) installed and configured.
- [`pi-acp`](https://github.com/svkozak/pi-acp) installed or reachable via `npx`.

## Install

### Zed extension

Install it as a dev extension from this checkout: open the command palette, run `zed: install dev extension`, and choose this directory. Zed builds the WASM module itself; `make install-local` builds locally and prints the same reminder.

The extension is not in the Zed extension registry yet, so installing as a dev extension is currently the way to use it. PR CI formats, lints, tests, and builds on the host (`cargo build`) only; the tagged release workflow is what builds `wasm32-wasip2` (see [Release](#release)).

### Pi package (user-level)

Install the Pi extension as a **user-level** Pi package:

```bash
pi install npm:zed-pi-snapshots                  # from npm
pi install git:github.com/Rouche01/zed-pi@v0.1.1 # or pinned to a tag
```

The git form needs the tag to exist on the remote, so install a tag the release workflow has already published. The repository's root `package.json` is a Pi package manifest pointing at `pi/extensions/pi-snapshots.ts`.

For local development, install this checkout directly:

```bash
pi install /path/to/zed-pi
```

> **Why user-level?** Project-local `.pi/extensions` only load after the project is trusted, and Pi cannot show the trust prompt when it runs under `pi-acp` (RPC mode). A project-local copy therefore silently never loads in Zed; a user-level package always does.

Check that it loaded with `pi list`. Automatic snapshots are on by default whenever the session runs inside a git repository; disable them for one run with the `--no-pi-snapshots` flag.

## Zed settings

Add `pi-acp` as an agent server and enable embedded editor context so selected code reaches Pi:

```json
{
  "agent_servers": {
    "pi-acp": {
      "type": "registry"
    }
  },
  "agent_server_overrides": {
    "pi-acp": {
      "env": {
        "PI_ACP_ENABLE_EMBEDDED_CONTEXT": "true"
      }
    }
  }
}
```

> Note: the exact setting path for environment overrides may differ by Zed version. Check the current Zed docs for external agents.

## Slash commands

Zed-side commands come from the Zed extension and run `git` directly:

| Command | What it does |
| --- | --- |
| `/pi-context` | Inserts the project Pi context from `.pi/prompts/zed-pi.md` (or `.pi/prompts/context.md`, `.pi/zed-pi-context.md`). |
| `/pi-mark` | Snapshots the worktree (tracked and untracked non-ignored files in the open worktree's scope) into a git tree under `refs/pi/snapshots/<id>`. Run it **before** letting Pi edit when the Pi package is not installed. |
| `/pi-revert [<id>] [confirm]` | Previews the diff against a snapshot and reverts nothing; the preview also lists every snapshot it knows about. No id targets the newest Pi turn snapshot; an explicit id such as `0003` or `#0003` picks any snapshot, including safety ones. `/pi-revert 0003 confirm` (or `/pi-revert confirm`) restores those paths, taking a safety snapshot of the current files first. Refuses when no snapshot exists. |
| `/pi-revert-all [confirm]` | Previews every uncommitted path (staged, unstaged, untracked) and reverts nothing. `/pi-revert-all confirm` restores tracked paths to `HEAD` and deletes untracked ones. Refuses while files are unmerged. |

Pi-side commands are registered by the Pi extension and appear in Zed's agent-panel slash menu because `pi-acp` forwards Pi's `get_commands` output:

| Command | What it does |
| --- | --- |
| `/snapshots` | Lists recorded snapshots with kind, time, entry id and message preview. |
| `/undo-turn [n\|#id]` | Reverts the worktree to a snapshot: by default the newest turn snapshot. `n` selects the n-th newest turn (`1` = newest); `#id` targets any snapshot id, including safety snapshots. Always previews first in a confirmation dialog rendered by Zed as a permission dialog, and takes a safety snapshot of the current files before changing anything. |

## Reverting one Pi turn

1. Install the Pi package user-level (see [Install](#install)) and configure `pi-acp` as above.
2. Let a turn that changes files run. Snapshots are created lazily, just before the first `edit`, `write`, or `bash` tool call of the turn; a turn that only reads files creates none.
3. Revert it from either side.

### Path A — agent panel: `/undo-turn`

```text
/undo-turn          # newest turn snapshot: preview dialog -> confirm
/undo-turn 2        # second-newest turn
/undo-turn #0004    # an explicit snapshot id (for example a safety snapshot)
```

The Pi extension computes the same diff the Zed extension does, shows it with `ctx.ui.confirm` (Zed renders it as a permission dialog with buttons), and after you approve it takes a safety snapshot and restores/deletes the listed paths. The result names the safety snapshot so the revert can itself be undone.

### Path B — Zed: `/pi-revert`

```text
/pi-revert                  # preview newest turn snapshot + list all snapshots
/pi-revert 0003 confirm     # apply snapshot 0003
/pi-revert #0003 confirm    # same, hash form
```

`/pi-revert` needs no Pi extension: metadata labels come from `refs/pi/meta` when present, and manual `/pi-mark` snapshots work the same way:

```text
/pi-mark          # before Pi starts
...               # Pi edits files
/pi-revert        # preview: what changed since the mark?
/pi-revert confirm
```

Snapshot reverts restore the *snapshot* state, not `HEAD`: your own uncommitted work from before the snapshot survives, and they still work if `HEAD` moved in the meantime. `/pi-revert-all` is the blunt instrument that resets the whole worktree to `HEAD`, including your own edits — which is why it always previews first and needs `confirm`.

## Safety-snapshot guarantee

- **Nothing changes without explicit confirmation.** Zed-side reverts only act when the `confirm` argument is present; `/undo-turn` only acts after the confirmation dialog is approved. Previews are the default.
- **Every revert is itself revertible.** Before writing anything, both sides snapshot the current worktree as a new ref. The result prints that safety snapshot's id; restore it with `/undo-turn #<safety id>` in the agent panel or `/pi-revert <safety id> confirm` in Zed.
- **No snapshot means refuse.** Without any snapshot, `/pi-revert` and `/undo-turn` refuse with an explanation instead of falling back to a blanket `HEAD` revert. Use `/pi-revert-all` deliberately if that is what you want.
- **No-op reverts write nothing.** If the worktree already matches the target, there is no safety snapshot and no writes.

## Known limits

Snapshot-based reverts (`/pi-revert`, `/undo-turn`):

- Restore the **worktree only**. The real git index is never modified, so staged content stays as you left it.
- Skip submodules (gitlinks) in comparisons and restores.
- Never capture, compare, delete, or restore ignored files.
- Empty directories are not tracked by git and may remain after files are deleted.
- The metadata `preview` stores up to 60 characters of the user's message in a git object; anyone who can read the repository can read it.
- Snapshot refs accumulate and are never deleted automatically. Remove one with `git update-ref -d refs/pi/snapshots/<id>`; metadata keeps at most the newest 50 entries, while refs stay usable by id.

`/pi-revert-all` is HEAD-relative and does update the index (`git restore --staged --worktree`); it refuses while files are unmerged.

## Deferred upstream wishes

A per-message revert button in Zed's agent panel is not something an extension can add today:

- `zed_extension_api` 0.3 exposes slash commands and worktree/git helpers, but no agent-panel UI API.
- Pi runs headless behind `pi-acp`, so the Pi extension cannot render chat UI either.
- pi-acp 0.0.36 advertises only `list`, `close`, and `delete` under `sessionCapabilities`, and Zed's ACP client has no `session/fork` support.

What would unblock it:

- **Zed core**: render a per-message rewind control for ACP sessions and add ACP `session/fork` client support.
- **pi-acp**: advertise `sessionCapabilities.fork` and implement `unstable_forkSession` with an entry-point parameter so a fork can target a specific message.

The shared metadata already records the user-message `entryId` for every turn (alongside `turnIndex`, `timestamp`, `preview`, and `scope`), and both sides tolerate unknown or missing fields. Once those upstream pieces land, a `session_before_fork` hook can restore the snapshot matching the forked entry — the same pattern as Pi's `git-checkpoint` example — without changing the snapshot format.

## Release

One tag releases both artifacts. Pushing a tag of the form `vX.Y.Z` runs [`.github/workflows/release.yml`](./.github/workflows/release.yml), which turns it into a GitHub Release once every check passes.

### Cut a release

1. Bump the version in the three files that carry it. They must all agree with the tag or the workflow stops:
   - `extension.toml` — `version`, the Zed extension.
   - `Cargo.toml` — `version` under `[package]`, the Rust crate.
   - `pi/package.json` — `version`, the Pi package.
2. Commit the bump, then tag and push the tag:

   ```bash
   git tag -a v0.2.0 -m "zed-pi v0.2.0"
   git push origin v0.2.0
   ```

3. The workflow then, in order:
   - checks that the tag matches the version in `extension.toml`, `Cargo.toml` and `pi/package.json` (a mismatch fails the run);
   - runs the same gate as PR CI: `cargo fmt --check`, `cargo clippy --locked -- -D warnings`, `cargo build --locked`, `cargo test --locked`, and `node --test pi/test/*.test.ts`;
   - installs the `wasm32-wasip2` target and builds the real extension artifact with `cargo build --locked --release --target wasm32-wasip2`;
   - publishes `pi/` to npm as `zed-pi-snapshots` (skipped when that version is already on npm);
   - creates the GitHub Release for the tag with `gh release create "$TAG" --generate-notes`.

Every step gates the next one: a version mismatch, a failing test, a failing WASM build or a failed npm publish means no GitHub Release is created. The workflow needs `contents: write` for the release and `id-token: write` for npm trusted publishing — there is no `NPM_TOKEN` secret — and uses the runner's `gh` CLI, so there is no third-party release action to trust.

The release gate can be re-run by hand from the Actions tab (`Release` → *Run workflow*, giving the tag name). If a release for that tag already exists, the re-run checks everything and leaves the release untouched.

### Install a release

- **Pi package**: `pi install npm:zed-pi-snapshots`, or pin a tag with `pi install git:github.com/Rouche01/zed-pi@v0.2.0`.
- **Zed extension**: install as a dev extension from a checkout of the tag (see [Install](#install)).

### npm publishing

`zed-pi-snapshots` is published to npm by the release workflow using **trusted publishing (OIDC)**: no `NPM_TOKEN` secret exists, provenance is generated automatically, and npm only accepts a publish from `.github/workflows/release.yml` in this repository.

One-time bootstrap: npm's trusted-publisher settings live under an existing package, so a brand-new name cannot be first-published with OIDC. The very first publish is manual (`npm publish ./pi --access public` from a logged-in account with 2FA). Then the trusted publisher is configured on npmjs.com as `Rouche01` / `zed-pi` / `release.yml`, and every later tag publishes with no token. A new trusted-publisher entry must complete its first publish within 2 days or it expires, so tag the next version soon after configuring it.

### Not automated yet

A release does not attach the `.wasm` (Zed builds the extension from source) and does not submit the extension to the Zed extension registry; that submission is a manual PR against `zed-industries/extensions`. Release notes come from `gh release create --generate-notes`; there is no `CHANGELOG.md`.

## Development

```bash
cargo fmt --check
cargo clippy -- -D warnings
cargo test
cargo build
node --test pi/test/*.test.ts
```

Node 24 runs the TypeScript tests directly with no dependencies. Both test suites build scratch repositories from `fixtures/cases.json` and assert identical snapshot trees, diffs, preview text, and post-revert `git status`; see [`docs/snapshot-format.md`](./docs/snapshot-format.md) for the shared contract and fixture format. The Pi package lives in [`pi/`](./pi/README.md).

## Project plan

See [PLAN.md](./PLAN.md) for the bootstrap roadmap, [the Pi snapshot plan](./.pi/plans/pi-side-snapshot-extension-for-chat-point-revert.md) for the chat-point revert design, and [the release CI/CD plan](./.pi/plans/release-ci-cd.md) for the release workflow.

## License

MIT — see [LICENSE](./LICENSE).

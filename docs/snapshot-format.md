# Snapshot format (shared contract)

This document is the contract between the two halves of `zed-pi`:

| Side | Language | Writes | Reads |
| --- | --- | --- | --- |
| Pi extension (`pi/extensions/pi-snapshots.ts`) | TypeScript | snapshot refs, metadata blob | metadata, refs |
| Zed extension (`src/*.rs`) | Rust (WASM) | snapshot refs (`/pi-mark`, safety snapshots) | metadata, refs |

Both sides must produce byte-identical snapshot trees for the same worktree state and
must compute the same diff for the same pair of states. The fixture tests in
`fixtures/` exist to keep them honest.

Nothing here writes files into the worktree: the WASM extension has no file-write API
and no stdin, so every artefact lives in git (objects and refs).

## Git layout

| Name | Object | Meaning |
| --- | --- | --- |
| `refs/pi/snapshots/<nnnn>` | tree | Worktree content of the scope at mark time. `nnnn` is zero-padded (`0001`). |
| `refs/pi/meta` | blob | JSON metadata (labels, chat ids). Optional: absent means "no labels". |
| `<gitdir>/pi-snapshot-index` | index file | Throwaway index used to hash the worktree. Never a real index; reset at the start of every operation. |

`<gitdir>` is `git rev-parse --absolute-git-dir`. Repository discovery is:

```sh
git -C <worktree> rev-parse --show-toplevel        # -> toplevel; all commands run here
git -C <worktree> rev-parse --show-prefix          # -> scope, e.g. "packages/app/" or ""
git -C <worktree> rev-parse --absolute-git-dir     # -> gitdir
```

All paths in git output are **repository-root-relative**. `scope` is the prefix of the
open worktree inside the repository; everything outside it is ignored. A command that
is not in a git repository fails with the git error; callers must refuse, not guess.

## Snapshot recipe

Take the snapshot through a throwaway index so the user's real index and `git status`
are never touched:

```sh
export GIT_INDEX_FILE="<gitdir>/pi-snapshot-index"
git -C <toplevel> read-tree --empty
git -C <toplevel> add -A -- <scope or ".">
git -C <toplevel> write-tree            # -> tree id
git -C <toplevel> update-ref refs/pi/snapshots/<nnnn> <tree id>
```

Invariants:

- The tree contains **all non-ignored files** in scope: tracked and untracked (hence
  `add -A` on an empty index). `.gitignore` rules apply, so ignored files are excluded.
- The real index is untouched; the worktree is never modified.
- `add` applies normal git clean filters (`.gitattributes`, LFS), so a stored blob is
  the object git would have stored, and `restore` reapplies the smudge filter.
- `nnnn = next snapshot id = max(existing ids from refs/pi/snapshots/*) + 1`, or `1`
  when none exist. Ids are never reused, even if a ref is later deleted.
- Snapshotting an unchanged worktree is idempotent in content: the same files yield
  the same tree id; only the ref name differs.

On the Pi side `pi.exec` has no `env` option, so pass the index through the shell:

```ts
await pi.exec("sh", ["-c",
  `GIT_INDEX_FILE=${gitdir}/pi-snapshot-index git -C ${toplevel} add -A -- ${pathspec}`]);
```

## Snapshot timing (Pi side)

A *turn* is delimited by Pi events, verified against pi-acp 0.0.36:

- `turn_start` arms the turn and provides `event.turnIndex`, `event.timestamp`
  (epoch milliseconds), and `ctx.sessionManager.getLeafId()` — the **user-message
  entry id**. That id is the turn's `entryId`.
- The snapshot is taken lazily at the first `tool_call` whose `event.toolName` is
  mutating (`edit`, `write`, `bash`), **before** the call runs. Turns that only read
  create no snapshot.
- `ctx.sessionManager.getSessionId()` is the turn's `sessionId`.

Do not take `entryId` from `tool_call`: at that point the leaf is the assistant's
tool-call message, a different id (observed: `8bb3e7c8` at `turn_start` vs `c101bf0d`
at `tool_call`).

Controls and gating:

- Automatic snapshots are on by default whenever the session cwd is inside a git
  repository; outside a repo the extension does nothing and says so on commands.
- Opt out for one run with the Pi CLI flag `--no-pi-snapshots` (registered by the
  extension as a boolean flag).
- No project-trust gate: the extension reads no project-local configuration and runs
  no project code, and Pi cannot grant project trust in RPC mode, so gating on
  `ctx.isProjectTrusted()` would silently disable snapshots in most pi-acp sessions.

## Metadata schema

A JSON document stored as a blob at `refs/pi/meta`:

```json
{
  "version": 1,
  "entries": [
    {
      "ref": "refs/pi/snapshots/0004",
      "kind": "turn",
      "sessionId": "01a2a2ef-e23f-7271-904c-3e5362e5e3b9",
      "entryId": "8bb3e7c8",
      "turnIndex": 0,
      "timestamp": 1798029962737,
      "scope": "",
      "preview": "fix the revert bug"
    }
  ]
}
```

| Field | Type | Meaning |
| --- | --- | --- |
| `version` | integer | Schema version. Currently `1`. |
| `entries[]` | array | One entry per snapshot, oldest first. |
| `ref` | string | Full ref name, `refs/pi/snapshots/<nnnn>`. |
| `kind` | string | `"turn"` (auto, from the Pi extension), `"safety"` (before a revert), `"manual"` (optional, `/pi-mark`). |
| `sessionId` | string \| null | Pi session id; `null` for safety/manual snapshots. |
| `entryId` | string \| null | User-message entry id of a turn; `null` otherwise. |
| `turnIndex` | integer \| null | `event.turnIndex` from `turn_start`; `null` when unknown. |
| `timestamp` | integer | Epoch milliseconds when the snapshot was taken. |
| `scope` | string | `rev-parse --show-prefix` at mark time (`""` for the repository root). |
| `preview` | string | First line of the user message, whitespace collapsed, max 60 characters, no trailing ellipsis; `""` when unknown. |

Writing (Pi side only — the Rust side cannot create blobs):

```sh
git hash-object -w <tempfile>                     # -> blob id
git update-ref refs/pi/meta <blob id>
```

Because the file is written to a temp path and hashed, `git status` in the worktree is
unaffected. Only the Pi extension writes metadata: it can create blobs (Node `fs` plus
`git hash-object`), while the Zed extension cannot (no file-write API, no stdin). The
Zed extension only reads metadata. A snapshot ref with no metadata entry is valid and
simply unlabelled.

Reading (either side):

```sh
git for-each-ref --format='%(refname)' refs/pi/snapshots/
git for-each-ref --format='%(objectname)' refs/pi/meta
git cat-file blob refs/pi/meta
```

Tolerance rules (both sides):

- Unknown fields are ignored; missing optional fields (`sessionId`, `entryId`,
  `turnIndex`, `preview`) are treated as `null` / `""`.
- If `refs/pi/meta` is absent, unreadable, not valid JSON, or `version` is greater
  than `1`, metadata is treated as **empty** — never as an error. Snapshots stay
  usable by ref; they just have no labels.
- A metadata entry whose `ref` does not exist is ignored.
- Metadata is advisory. The refs under `refs/pi/snapshots/` are the source of truth.
- Writers keep at most the newest 50 entries; older entries are dropped from the
  document on write. Refs are never deleted automatically; `git update-ref -d` is a
  user action.

## Target resolution

- Default target (`/pi-revert` with no id, `/undo-turn` with no argument): the newest
  entry with `kind: "turn"`; if there is no metadata entry for it, the newest snapshot
  ref. Safety snapshots are never chosen by default.
- `turn n` (`/undo-turn 2`): the n-th newest `kind: "turn"` entry (1 = newest).
- Explicit snapshot id (`/pi-revert 0004`): any existing snapshot ref, including
  safety snapshots.
- No snapshot at all: refuse with an explanation; never fall back to a HEAD-relative
  revert.
- The Zed extension resolves targets the same way, with one API constraint:
  `complete-slash-command-argument` receives no worktree, so it cannot read the
  repository to list snapshots. Its only completion is `confirm`; instead,
  `/pi-revert` prints the snapshot list (newest first, with the same labels) in its
  preview output.

## Diff and restore recipe

Compare the snapshot tree with the current worktree, both restricted to `scope`:

```sh
git -C <toplevel> ls-tree -r -z <tree>                     # snapshot: "<mode> <type> <oid>\t<path>\0"

export GIT_INDEX_FILE="<gitdir>/pi-snapshot-index"
git -C <toplevel> read-tree --empty
git -C <toplevel> add -A -- <scope or ".">
git -C <toplevel> ls-files -s -z                           # current: "<mode> <oid> <stage>\t<path>\0"
```

Rules:

- Ignore gitlink entries (mode `160000`): submodule state is not compared or restored.
- `restore`: paths present in the snapshot whose current oid differs or which are
  missing now.
- `delete`: paths present now but absent from the snapshot.
- Paths with equal oids are left alone, so pre-mark edits of the user's own survive
  untouched.

Apply:

```sh
git -C <toplevel> restore --source <tree> --worktree -- <restore paths...>
```

`restore` works even when a path is untracked in the real index and leaves the index
unchanged. Deletions are split by real-index membership:

```sh
git -C <toplevel> ls-files -z -- <delete paths...>     # which of them are tracked
git -C <toplevel> rm -f -- <tracked delete paths...>
git -C <toplevel> clean -f -d -- <untracked delete paths...>
```

No path may appear in both lists. Every path is passed after `--`.

The user-facing preview lists the two groups with identical formatting on both sides:
two-space indent, the word `restore` or `delete`, then the path padded so paths align:

```text
  restore  src/lib.rs
  delete   notes/tmp.txt
```

(`restore` is followed by two spaces, `delete` by three, so the path starts at column 11.)

## Safety snapshot

Before applying any revert (both sides, both paths), take a snapshot of the current
worktree with the same recipe and assign it the next id.

- The Pi extension records a metadata entry for it: `kind: "safety"`, `entryId: null`,
  `turnIndex: null`, `sessionId: null`, `preview: "before revert of <target ref>"`.
- The Zed extension creates the same ref but cannot write a metadata entry, so its
  safety snapshot is an unlabelled ref. This is fine for target resolution: `turn n`
  numbering counts only `kind: "turn"` entries, and the default target only falls back
  to "newest ref" when no metadata exists at all.

A revert is therefore itself undoable via `/pi-revert <safety id>`. If the worktree
already equals the target snapshot there is nothing to do: no safety snapshot and no
writes.

## Known limits (by design)

- Only the worktree is restored. The real index is never modified, so staged content
  stays as the user left it.
- Submodules (gitlinks) are skipped in comparison and restore.
- Ignored files are never captured, compared, deleted, or restored.
- Empty directories are not tracked by git and may remain after files are deleted.
- `preview` stores up to 60 characters of the user's message in a git object; it is
  visible to anyone who can read the repository.

## Fixtures

`fixtures/` holds scratch repositories and the expectations used by both test suites.
For each fixture the Rust and TypeScript tests must assert the same:

1. the tree id produced by the snapshot recipe,
2. the `restore` and `delete` lists for the current worktree,
3. the formatted preview text (`restore`/`delete` lines are identical in both sides),
4. `git status --porcelain=v1 -uall` after applying the revert.

`fixtures/cases.json` is read by both suites (`src/fixture_tests.rs` and
`pi/test/fixtures.test.ts`). Its shape is:

```json
{
  "version": 1,
  "cases": [
    {
      "name": "case-name",
      "description": "why the expected post-state looks like this",
      "scope": "" | "packages/app/",
      "initial": { "path": "committed content" },
      "preMark": { "write": {}, "delete": [], "stage": [], "rm": [] },
      "postMark": { "write": {}, "delete": [], "stage": [], "rm": [] },
      "expected": {
        "snapshot": { "id": 1, "ref": "refs/pi/snapshots/0001", "tree": "<oid>",
                      "entries": { "path": "<blob oid>" } },
        "diff": { "restore": [], "delete": [] },
        "preview": "  restore  path\n  delete   other",
        "files": { "path": "content after revert" },
        "absent": ["path that must not exist after revert"],
        "status": "git status --porcelain=v1 -uall after revert (no trailing newline)"
      }
    }
  ],
  "metadata": {
    "description": "...",
    "blob": "exact metadata JSON stored through refs/pi/meta",
    "refs": ["refs/pi/snapshots/0001", "..."],
    "expected": {
      "entries": [
        { "ref": "...", "kind": "turn", "entryId": "...", "turnIndex": 0,
          "timestamp": 0, "preview": "..." }
      ],
      "defaultTarget": { "id": 2, "ref": "refs/pi/snapshots/0002" },
      "explicitTarget": { "id": 3, "ref": "refs/pi/snapshots/0003" }
    }
  }
}
```

Each test suite builds a fresh scratch repository per case: write `initial` and
commit it, apply `preMark` (user changes before the mark), take the snapshot, apply
`postMark` (the Pi turn), assert the tree/entries/diff/preview, apply the revert, and
assert the resulting files, absences and status. Operation order is `write`, `delete`
(filesystem delete), `stage` (`git add --`), `rm` (`git rm -q --`). Ignored files are
written through `write` and must never appear in snapshot entries.

Expectations for `status` follow the documented index limit: `git rm -f` removes a
staged new file from both index and worktree, so it leaves no status, while a staged
`git rm` made after the mark stays staged (`D `) and the restored worktree file also
shows as untracked (`??`). Cases assert that documented post-state and explain it in
their `description` field.

The `metadata` section is optional for case authors but checked by both suites: each
side parses `blob`, compares the shared fields, resolves the default and explicit
targets against `refs`, and reads the same blob back through `refs/pi/meta`.

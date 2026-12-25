# zed-pi Pi extension

The Pi-side half of `zed-pi`: it snapshots the worktree at the start of every turn
that mutates files and stores which chat entry each snapshot belongs to, so a turn can
be reverted later. The format is specified in [`../docs/snapshot-format.md`](../docs/snapshot-format.md);
see the [root README](../README.md) for the Zed extension, both revert paths, and the
safety-snapshot guarantee. The project is parked — see the [root README Status section](../README.md#status);
for new setups [`pi-rewind`](https://github.com/arpagon/pi-rewind) is the maintained alternative.

## Install (user level)

Install it as a user-level Pi package — **not** project-local:

```bash
pi install npm:zed-pi
```

Project-local `.pi/extensions` only load after the project is trusted, and Pi cannot
show the trust prompt when it runs under `pi-acp` (RPC mode), so a project-local copy
would silently never load in Zed. A user-level package always loads.

For local development, install this checkout directly:

```bash
pi install /path/to/zed-pi
```

Check it is loaded with `pi list`, or run a Pi session and look for the extension's
commands.

## Commands and controls

- `/snapshots` — list recorded snapshots with kind, time, entry id and message preview.
- `/undo-turn` — revert to the newest turn snapshot; `/undo-turn 2` reverts to the
  second newest turn (`1` = newest); `/undo-turn #0004` targets an explicit snapshot id
  (for example a safety snapshot). Always previews first in a confirmation dialog
  (rendered by Zed as a permission dialog); takes a safety snapshot of the current
  files before changing anything.
- `--no-pi-snapshots` — Pi CLI flag that disables automatic per-turn snapshots for the
  run.

Snapshots are created lazily: a turn that only reads files creates none. Both revert
paths (`/undo-turn` here and `/pi-revert` in Zed) share the snapshot format, so the
Zed extension can list and revert the snapshots this package records.

## Tests

No dependencies are needed; Node 24 runs the TypeScript tests directly:

```bash
node --test pi/test/*.test.ts
```

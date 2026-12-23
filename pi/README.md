# zed-pi Pi extension

The Pi-side half of `zed-pi`: it snapshots the worktree at the start of every turn
that mutates files and stores which chat entry each snapshot belongs to, so a turn can
be reverted later. The format is specified in [`../docs/snapshot-format.md`](../docs/snapshot-format.md).

## Install (user level)

Install it as a user-level Pi package — **not** project-local:

```bash
pi install git:github.com/Rouche01/zed-pi@v1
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

## Tests

No dependencies are needed; Node 24 runs the TypeScript tests directly:

```bash
node --test pi/test/*.test.ts
```

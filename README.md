# zed-pi

A Zed editor extension that makes the [Pi coding agent](https://github.com/earendil-works/pi) feel right at home.

- Select code in Zed and ask Pi about it.
- Open a persistent chat panel using Zed's native agent view.
- Revert uncommitted changes deliberately, with a preview before anything is destroyed.

`zed-pi` does **not** replace the ACP bridge. It works alongside [`pi-acp`](https://github.com/svkozak/pi-acp), which already connects Zed's agent panel to Pi over the [Agent Client Protocol](https://agentclientprotocol.com/overview/introduction).

## Prerequisites

- [Zed](https://zed.dev) with external agent support.
- [Pi](https://github.com/earendil-works/pi) installed and configured.
- [`pi-acp`](https://github.com/svkozak/pi-acp) installed or reachable via `npx`.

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

| Command | What it does |
| --- | --- |
| `/pi-context` | Inserts the project Pi context from `.pi/prompts/zed-pi.md` (or `.pi/prompts/context.md`, `.pi/zed-pi-context.md`). |
| `/pi-mark` | Snapshots the worktree (tracked and untracked files, minus ignored ones) into a git tree under `refs/pi/snapshots/<id>`. Run it **before** letting Pi edit. |
| `/pi-revert` | Previews the diff against a snapshot and reverts nothing; lists every snapshot it knows about. Target defaults to the newest Pi turn snapshot; `/pi-revert 0003` picks one explicitly. `/pi-revert 0003 confirm` (or `/pi-revert confirm`) restores those paths, taking a safety snapshot of the current files first. Refuses when no snapshot exists. |
| `/pi-revert-all` | Previews every uncommitted path (staged, unstaged, untracked) and reverts nothing. `/pi-revert-all confirm` restores tracked paths to `HEAD` and deletes untracked ones. Refuses while files are unmerged. |

### Reverting one Pi turn

```text
/pi-mark          # before Pi starts
...               # Pi edits files
/pi-revert        # preview: what changed since the mark?
/pi-revert confirm
```

`/pi-revert` restores the *marked*, not `HEAD`-relative, state, so it keeps your
own uncommitted work that existed before the mark and still works if `HEAD`
moved in the meantime. It only touches the worktree — the git index is left as
you left it, and submodules are not compared.

Snapshots live in git rather than in plain files because the extension cannot
write files: list them with `git for-each-ref refs/pi/snapshots/` and drop one
with `git update-ref -d refs/pi/snapshots/<id>`. Git keeps their objects alive,
so prune old snapshots if the repository grows.

`/pi-revert-all` is the blunt instrument: it restores the whole worktree to
`HEAD`, including your own edits, which is why it needs an explicit `confirm`
and always lists what it will touch first.

## Development

```bash
cd zed-pi
cargo build
cargo test
```

## Project plan

See [PLAN.md](./PLAN.md).

## License

MIT

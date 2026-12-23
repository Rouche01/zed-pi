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
| `/pi-revert-all` | Prints every uncommitted path (staged, unstaged, untracked) and **reverts nothing**. Add the argument `confirm` (`/pi-revert-all confirm`) to restore tracked paths to `HEAD` and delete untracked ones. Refuses while files are unmerged. |
| `/pi-revert` | Reserved for reverting a single Pi turn. It currently refuses: no per-turn snapshot is recorded yet, and it will not fall back to a blanket revert. |

`/pi-revert-all` is the intentional, blunt instrument: it restores the whole
worktree to `HEAD`, including your own edits, which is why it needs an explicit
`confirm` and always lists what it will touch first.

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

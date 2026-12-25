# Per-message rewind/edit for Pi threads via pi-acp

## Goal

Make Zed's per-message **edit / rewind** affordance work for Pi threads by adding rewind support
to `pi-acp` (and whatever minimal Zed-side coordination is needed). A user could then rewind the
conversation to an earlier message — ideally restoring the worktree to the matching turn snapshot
at the same time — instead of only being able to undo worktree state with a slash command.

## What exists today

### Zed side (main, 2026-12-24)

- Per-message edit/rewind in the agent panel: `crates/agent_ui/src/conversation_view/thread_view.rs`
  (~7892-7990), `rewind_to_cursor` in `crates/acp_thread/src/acp_thread.rs` (~8394).
- The affordance is gated by `can_rewind_to` (`acp_thread.rs:4575-4597`): it needs either native
  truncation (`supports_truncate`, native agent only) or the **ACP v2 cursor capability**, under
  the `AcpBetaFeatureFlag`.
- Zed `main` moved to ACP v2 (`acp_v2::*` in `acp_thread`) with a v1 adapter
  (`crates/agent_servers/src/acp/v1.rs`). The v1 path already handles a `CursorUpdate` session
  update (`acp_thread.rs:5487-5494`) and a `cursor` concept; v2 has `SessionRewound`.
- **Fork Thread** exists in Zed main (`agent_panel.rs:5832`, `supports_fork_session` ~5751) and
  works over v1 (`v1.rs:1667-1720`). Installed Zed 1.33.0 (2026-12-16) contains no
  `session/fork` / "Fork Thread" strings — the UI likely needs a newer build (unverified).

### pi-acp (0.0.36, `svkozak/pi-acp@47dacdf`)

- Advertises `protocolVersion: 1` (`src/acp/agent.ts:297-318`), so a Pi thread in Zed runs the v1
  path.
- Session methods: `new`, `prompt`, `load`, `resume`, `delete`, `steering`, `update`. **No
  rewind/truncate/undo.**
- Advertises `sessionCapabilities.fork` and implements `unstable_forkSession`
  (`agent.ts:325`, `1253-1335`).
- Sends: `agent_message_chunk`, `agent_thought_chunk`, `user_message_chunk`, `tool_call`,
  `tool_call_update` (with structured `diff` only for Pi's built-in `edit`/`write`),
  `available_commands_update` (once after `session/new`/`load`/`resume`/`fork`),
  `current_mode_update`, `config_option_update`, `session_info_update`, `usage_update`,
  `request_permission` (for `ctx.ui.select`/`confirm`).
- Never sends: `plan`/`plan_update`/`plan_removed`, `notice`, `compaction_update`,
  `cursor_update`, any rewind.
- `ctx.ui.input`/`ctx.ui.editor` are mapped to ACP form elicitation (`extension-ui-form.ts`)
  though the README says "not supported yet"; Zed main advertises form elicitation.

### Pi side

- Pi can fork/switch sessions (`ctx.fork`, `ctx.newSession`), so the underlying capability to
  truncate a conversation exists.
- The Pi extension API exposes `pi.registerCommand`, `ctx.ui`, `ctx.sessionManager`
  (`getBranch`, `getLeafEntry`, …) and events (`tool_call`, `turn_start`, `session_before_fork`, …).
- Our extension (`pi/extensions/pi-snapshots.ts`) already snapshots per turn and restores the
  worktree from `/undo-turn`; the conversation is untouched.

### The gap

Today a Pi user can restore files with `/undo-turn`, but the conversation stays as-is; Zed's
per-message edit/rewind button does not appear for a Pi thread because pi-acp exposes neither
cursor/rewind support nor truncation.

## Approach (research first, then upstream)

### Phase 0 — pin down the protocol (read, don't guess)

- **Run your own pi-acp fork in Zed without waiting for upstream.** Zed accepts a custom agent
  server, so a local build of the fork can sit next to the registry-installed one:

  ```json
  {
    "agent_servers": {
      "pi-acp-dev": {
        "type": "custom",
        "command": "node",
        "args": ["/path/to/pi-acp/dist/index.js"],
        "env": { "PI_ACP_ENABLE_EMBEDDED_CONTEXT": "true" }
      }
    }
  }
  ```

  `pi-acp`'s bin is `dist/index.js`, so a clone plus `npm install && npm run build` is enough. The
  entry name (`pi-acp-dev`) is what appears in the new-thread menu; keep the registry entry
  (`pi-acp`) alongside it to compare. Use `dev: open acp logs` to inspect the traffic. Nothing has
  to be merged upstream to use it — and only after it works locally is a PR to `svkozak/pi-acp`
  worth opening.

- Read the ACP v1/v2 spec (agentclientprotocol.com) for cursor/rewind: what the client sends, what
  the agent returns (`session_rewound` / cursor updates / capability flags), and what the v2
  prompt-lifecycle defines.
- Read Zed's adapters: `crates/agent_servers/src/acp/{v1,v2}.rs` and `acp_thread.rs` around
  `can_rewind_to` / `supports_truncate` / `AcpBetaFeatureFlag` / `rewind_to_cursor` to find the
  minimal thing a v1 agent must advertise for Zed to show the button (if anything) and what is
  v2-only.
- Confirm the currently installed Zed need only be upgraded for Fork Thread, or whether the
  installed 1.33.0 already shows something useful with pi-acp's advertised `fork`.

**Deliverable**: a short note of the exact handshake Zed needs (capability flag, session update
shape, request/response) before any code.

### Phase 1 — pi-acp: cursors and rewind

- Track a **cursor per user message** in a session (map from Pi session entry/leaf id to cursor).
- Advertise whichever capability Zed requires, and emit the corresponding session update.
- Implement the rewind request: truncate/switch the Pi session to that cursor (using Pi's
  session/fork APIs), emit the rewind result, keep `session/load`/`resume` and
  `available_commands_update` consistent afterwards.
- Keep pi-acp **agnostic about files**: conversation rewind is its job; worktree restore belongs to
  a Pi extension. Emit an observable Pi-side signal (e.g. a new pi-acp → Pi event) that an
  extension can hook, so `pi/extensions/pi-snapshots.ts` can restore the matching snapshot on
  rewind. If no signal is possible, document rewind as conversation-only.

### Phase 2 — Zed coordination (only if needed)

- If the v1 path cannot surface the button, either negotiate ACP v2 from pi-acp (the adapter exists
  in Zed main) or open an upstream Zed PR for the v1 cursor path.
- Verify against a real Zed build that ships the capability (main or a release after 1.33.0).

### Phase 3 — tests and docs

- pi-acp unit tests for the cursor mapping and the rewind request.
- Manual check in Zed: rewind to an earlier user message, then confirm the worktree was restored
  (when the extension hook is wired).
- Update this repo's README (the per-message rewind would replace the `/undo-turn` workaround) and
  `docs/snapshot-format.md` if the worktree restore is driven by cursor metadata.

## Open decisions

- **ACP v1-with-cursor vs ACP v2**: whichever is the minimal, supported path; depends on Phase 0.
- **Conversation-only rewind vs rewind + worktree restore**: and if the latter, how pi-acp notifies
  a Pi extension (new hook vs an existing event).
- **Scope**: upstream PR to `svkozak/pi-acp` only, or also a Zed PR.
- **Keep `/undo-turn`?** Yes — `/undo-turn` is worktree-only and works without any protocol
  support; rewind is conversation (+ optional worktree).
- **Fork Thread quick win**: pi-acp already advertises `fork` and implements
  `unstable_forkSession` — check whether a newer Zed shows Fork Thread for Pi threads; if yes, that
  covers part of the UX before rewind lands.

## Guardrails

- Read the ACP spec and Zed's adapters before coding; do not guess message shapes.
- Upstream PRs follow the target repo's rules (pi-acp is `svkozak/pi-acp`; Zed is
  `zed-industries/zed`; note Zed's extension registry `AI_POLICY` does not apply to code PRs, but
  the project's contribution rules do).
- No changes to the snapshot format or `refs/pi/*` namespace.
- Verify on a real Zed build before claiming the button works; mark untested pieces as unverified.

## Todos

- [ ] Phase 0: read ACP cursor/rewind spec + Zed `v1.rs`/`v2.rs`/`acp_thread.rs`; write the
      handshake note.
- [ ] Confirm whether a newer Zed shows Fork Thread for Pi threads (pi-acp already advertises fork).
- [ ] Prototype in a pi-acp fork: cursor per user message, capability, rewind handling, truncation
      via Pi's session API.
- [ ] Decide the file-restore signal (pi-acp → Pi hook) and wire it in `pi/extensions/pi-snapshots.ts`.
- [ ] Draft the upstream PR to `svkozak/pi-acp` with tests and docs.
- [ ] Optional: Zed-side PR if the v1 cursor path is missing.

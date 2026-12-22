# zed-pi Plan

`zed-pi` is a thin Zed editor extension that makes the [Pi coding agent](https://github.com/earendil-works/pi) feel native inside Zed. It intentionally does **not** replace the existing ACP bridge (`pi-acp`). Instead, it augments Zed's built-in agent panel with Pi-friendly commands, context selection, and safe revert for automatic edits.

## Why this scope?

- Zed's agent/chat panel talks to external agents over the Agent Client Protocol (ACP).
- `pi-acp` already implements the ACP ↔ Pi RPC bridge, supports streaming, tool calls, sessions, and slash commands.
- A separate ACP server fork would fragment users and add maintenance overhead for minor UX gains.
- A small Rust/WASM Zed extension can provide the missing UI affordances (selection → ask, revert) without reimplementing the agent protocol.

## Plan

1. **Create the repo directory and initialize it**  
   Set up `~/Projects/zed-pi` as a Git repository with a Rust-flavored `.gitignore`.

2. **Write the plan into a document**  
   Create this `PLAN.md` so the roadmap is tracked in the repo.

3. **Add a high-level README.md**  
   Summarize the project, prerequisites, install steps, and Zed configuration for `pi-acp` / `zed-pi`.

4. **Scaffold the Rust Zed extension**  
   Add `Cargo.toml`, `extension.toml`, and `src/lib.rs` using the `zed_extension_api` crate.

5. **Implement command wiring in Rust**  
   Register v1 commands:
   - `Ask Pi about selection` — opens the Zed agent panel and pre-loads the current selection as context.
   - `Revert last Pi edits` — restores pre-edit snapshots from the last Pi tool-call turn.

6. **Add project-level Pi configuration**  
   Ship a `.pi/settings.json` in the repo and document how other projects can configure Pi for Zed usage.

7. **Add a GitHub Actions CI workflow**  
   Run `cargo check`, `cargo clippy`, `cargo fmt --check`, and `cargo test` on every push/PR.

8. **Add dev tooling scripts**  
   Add a `justfile` or `Makefile` for local build/test/pack/install workflows.

9. **Validate the bootstrap**  
   Run `cargo build` and `cargo test`. Fix any compile errors or missing metadata.

10. **Make the first commit**  
    Stage the skeleton, plan, README, CI, and `.pi` settings, and commit with a descriptive message.

## Later extensions

- Richer context-menu integration when Zed exposes more APIs.
- Plan-mode integration via Pi's `plan-mode` extension.
- MCP server wiring once stable in both Zed and Pi.
- Inline diff preview / apply control if Zed's agent UI does not expose it.

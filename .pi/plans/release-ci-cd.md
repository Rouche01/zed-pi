# Release CI/CD for zed-pi

## Goal

Add a tag-triggered release workflow so one git tag (`vX.Y.Z`) covers both artifacts in this
repository — the Zed extension (Rust/WASM) and the Pi package (TypeScript) — publishes a GitHub
Release, validates the real WASM artifact, and records the release process in the README.

This document is the starting point for that work. Read it first, then `AGENTS.md`,
`docs/snapshot-format.md`, `README.md` and `git log --oneline -10`.

## What exists today

- **Branch state**: `feat/pi-revert` holds 6 commits ahead of `origin/feat/pi-revert`
  (todos 1–7 of the snapshot plan) plus the annotated tag `v0.1.0` (local, not pushed).
  The working tree is clean. Nothing on `main` has these changes yet.
- **`.github/workflows/ci.yml`**: two jobs, both triggered on `push`/`pull_request` to `main`:
  - `check`: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo build` (host),
    `cargo test`; cargo cache keyed on `hashFiles('**/Cargo.lock')` (note: `Cargo.lock` is
    gitignored, so that key is effectively empty — see Known issues).
  - `pi-extension`: Node 24, `node --test pi/test/*.test.ts` (no `npm install`; Node 24
    runs the TypeScript directly).
- **No release workflow.** No tag-triggered job, no GitHub Release automation, no WASM
  build in CI. The README states this honestly: installing the Zed extension is currently
  "install dev extension".
- **Versions**: `extension.toml` `version = "0.1.0"`, `Cargo.toml` `version = "0.1.0"`,
  `pi/package.json` `"version": "0.1.0"` (and `"private": true`). Root `package.json` is a
  Pi package manifest with no version field.
- **Install paths**: Zed extension via `zed: install dev extension` (or the Zed registry once
  published); Pi package via `pi install git:github.com/Rouche01/zed-pi@v0.1.0` (user-level;
  the tag must exist on the remote for this to resolve).
- **LICENSE**: MIT (added in the release commit `6027e52`).

## Approach

Keep the release pipeline minimal and add publishing steps one at a time:

1. **Tag-triggered verify + release.** A new `.github/workflows/release.yml` triggered by
   `push` on tags matching `v*` (plus `workflow_dispatch` with a tag input for re-runs):
   - verify that the tag (`vX.Y.Z`) matches the version in `extension.toml`, `Cargo.toml`
     and `pi/package.json` — fail loudly on a mismatch;
   - run the same checks as PR CI (`cargo fmt --check`, `cargo clippy -- -D warnings`,
     `cargo test`, `cargo build`, `node --test pi/test/*.test.ts`);
   - install the WASM target (`rustup target add wasm32-wasip2`) and build the real
     extension artifact (`cargo build --release --target wasm32-wasip2`) — the one thing
     local runs could not verify;
   - create the GitHub Release from the tag with generated notes (`gh release create "$TAG"
     --generate-notes`) only after all of the above pass.
   Workflow permissions: `contents: write` (needed for the release), nothing broader.
   Prefer the runner's preinstalled `gh` CLI over third-party release actions to avoid new
   dependencies. Do not duplicate the `check` job's steps silently — either reuse a
   composite/reusable workflow or keep the release job self-contained and small; decide in
   the PR and keep `ci.yml` as the PR gate.

2. **Merge strategy and the tag.** `v0.1.0` points at `6027e52` on `feat/pi-revert`. Either:
   - merge `feat/pi-revert` to `main` with a merge commit (tag stays reachable from `main`), or
   - squash-merge and move `v0.1.0` to the squash commit before pushing.
   Do not squash without re-tagging; a tag on an unreachable commit is a release nobody can
   install from. Push the branch and the tag (`git push && git push origin v0.1.0`) only
   after that decision.

3. **Branching.** Do this work on a new branch `ci/release`, based on `main` after
   `feat/pi-revert` is merged (or on `feat/pi-revert` if parallel work is wanted, in which
   case the PR base is that branch). One PR for the release workflow; publishing extensions
   (npm, Zed registry) are separate later PRs.

4. **Out of scope for the first release PR**: publishing the Pi package to npm and opening
   a PR against the Zed extension registry. Both are follow-ups listed below.

## Open decisions

- **GitHub Release contents**: notes only, or also attach the built `.wasm`? The Zed
  extension builds from source in Zed; attaching it is optional.
- **npm publish** for the Pi package: `pi install git:…@v0.1.0` works without npm, so npm is
  a convenience. It needs `"private": true` removed from `pi/package.json`, an `NPM_TOKEN`
  secret and a `npm publish ./pi` step (consider `--provenance`). Keep it out of the first PR
  unless wanted.
- **Zed registry publishing**: the Zed extension registry is PR-based (submission to
  `zed-industries/extensions` with `extension.toml` and a source commit). Verify the current
  procedure (version bump, submodule commit, registry PR) before automating anything; the
  safe first step is documenting the manual steps in the README.
- **Where release notes come from**: `gh release create --generate-notes` is enough to
  start; a `CHANGELOG.md` (none exists today) can come later.

## Known issues to decide on

- `Cargo.lock` is in `.gitignore`, so `.github/workflows/ci.yml`'s cache key
  `hashFiles('**/Cargo.lock')` is empty and hashes nothing. Either commit `Cargo.lock`
  (typical for binaries) or drop the lock file from the cache key — small follow-up, keep
  it separate from the release workflow commit if possible.
- `pi/package.json` has `"private": true` (correct while only git installs are supported).
- Root `package.json` has no `version`; only `pi/package.json` carries the package version.
- The Zed extension CI build is host-only today; the release workflow is where
  `wasm32-wasip2` gets validated.

## Guardrails

- One tag, one version: `vX.Y.Z` must equal `extension.toml`, `Cargo.toml` and
  `pi/package.json` versions; the workflow fails otherwise.
- No new runtime dependencies without asking; prefer `gh` CLI over new actions.
- Do not change extension command behaviour in the release PR; keep `extension.toml` and
  `README.md` in sync with what the workflow actually does.
- Global rule: never `git commit`/`git tag` until the user has reviewed the diff; show the
  diff, wait for approval, then run the command.
- Run `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `cargo build`, and
  `node --test pi/test/*.test.ts` before saying any step is done.

## Todos

- [x] Decide the merge strategy for `feat/pi-revert` so the `v0.1.0` tag stays reachable; merge, push the branch and the tag, then create `ci/release` from `main`.
- [x] Add `.github/workflows/release.yml` triggered by `push` tags `v*` and `workflow_dispatch`: `contents: write` permission, tag-vs-version check against `extension.toml`/`Cargo.toml`/`pi/package.json`, and the existing Rust + Pi test gates.
- [x] Add the real artifact build to the release job: `rustup target add wasm32-wasip2` and `cargo build --release --target wasm32-wasip2`.
- [x] Create the GitHub Release from the tag with generated notes (`gh release create … --generate-notes`) gated on all previous steps passing.
- [x] Document the release process in `README.md`: how a tag becomes a release, which files carry the version, how to install the released Zed extension and Pi package.
- [x] npm publishing of the Pi package: no token secret — trusted publishing (OIDC) instead, plus the one-time manual bootstrap of `zed-pi@0.1.1` that npm requires before a trusted publisher can be configured.
- [x] Follow-up (separate PR): verify and document the Zed registry submission/update flow, automating it only if the process is stable. Verified 2026-12-25 — **not submittable and not needed**: Zed removed extension-provided slash commands (packaging rejects manifests with `slash_commands`) and the registry rejects extension ids starting with `zed-`; the extension also has no working runtime surface on current Zed. The registry path is closed; see [the pi-acp rewind plan](./pi-acp-rewind.md) for what is left.

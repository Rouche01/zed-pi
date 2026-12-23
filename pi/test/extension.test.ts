import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import zedPiSnapshots from "../extensions/pi-snapshots.ts";
import { snapshotRef } from "../lib/core.ts";
import { discoverRepo, listSnapshotRefs, readMetadata } from "../lib/git.ts";
import {
  commitAll,
  createFakeCtx,
  createFakePi,
  exists,
  git,
  makeRepo,
  nodeExec,
  read,
  status,
  write,
} from "./helpers.ts";

function start(flags: Record<string, unknown> = {}) {
  const fake = createFakePi({ flags });
  zedPiSnapshots(fake.api as never);
  return fake;
}

async function setupRepoWithWip() {
  const repo = await makeRepo();
  write(repo, "tracked.txt", "base\n");
  write(repo, "untouched.txt", "base\n");
  await commitAll(repo);
  write(repo, "tracked.txt", "user wip\n");
  write(repo, "scratch.txt", "user scratch\n");
  return repo;
}

async function repoState(repo: string) {
  const discovered = await discoverRepo(nodeExec, repo);
  assert.ok(discovered);
  return {
    discovered,
    refs: await listSnapshotRefs(nodeExec, discovered),
    metadata: await readMetadata(nodeExec, discovered),
  };
}

test("read-only turns create no snapshot", async () => {
  const repo = await setupRepoWithWip();
  const fake = start();
  const { ctx } = createFakeCtx({ cwd: repo, userMessage: "explain this file" });

  await fake.emit("session_start", {}, ctx);
  await fake.emit("turn_start", { turnIndex: 0, timestamp: Date.now() }, ctx);
  await fake.emit("tool_call", { toolName: "read", toolCallId: "call-1", input: {} }, ctx);
  await fake.emit("turn_end", { turnIndex: 0 }, ctx);

  const state = await repoState(repo);
  assert.deepEqual(state.refs, []);
  assert.deepEqual(state.metadata, []);
});

test("the first mutating tool call of a turn snapshots once and records metadata", async () => {
  const repo = await setupRepoWithWip();
  const fake = start();
  const { ctx } = createFakeCtx({
    cwd: repo,
    leafId: "8bb3e7c8",
    sessionId: "session-1",
    userMessage: "fix the revert bug\nplease",
  });

  const timestamp = 1_798_029_962_737;
  await fake.emit("session_start", {}, ctx);
  await fake.emit("turn_start", { turnIndex: 0, timestamp }, ctx);
  await fake.emit("tool_call", { toolName: "read", toolCallId: "call-1", input: {} }, ctx);
  await fake.emit("tool_call", { toolName: "write", toolCallId: "call-2", input: {} }, ctx);
  await fake.emit("tool_call", { toolName: "edit", toolCallId: "call-3", input: {} }, ctx);
  await fake.emit("turn_end", { turnIndex: 0 }, ctx);

  const state = await repoState(repo);
  assert.deepEqual(state.refs, [snapshotRef(1)], "exactly one snapshot per turn");
  assert.equal(state.metadata.length, 1);
  assert.deepEqual(state.metadata[0], {
    ref: snapshotRef(1),
    kind: "turn",
    sessionId: "session-1",
    entryId: "8bb3e7c8",
    turnIndex: 0,
    timestamp,
    scope: "",
    preview: "fix the revert bug please",
  });

  // A second turn gets the next id and its own entry id.
  const secondCtx = createFakeCtx({ cwd: repo, leafId: "b4c5afd2", userMessage: "second turn" }).ctx;
  await fake.emit("turn_start", { turnIndex: 1, timestamp: timestamp + 1000 }, secondCtx);
  await fake.emit("tool_call", { toolName: "bash", toolCallId: "call-4", input: {} }, secondCtx);
  await fake.emit("turn_end", { turnIndex: 1 }, secondCtx);

  const after = await repoState(repo);
  assert.deepEqual(after.refs, [snapshotRef(1), snapshotRef(2)]);
  assert.equal(after.metadata.length, 2);
  assert.equal(after.metadata[1].entryId, "b4c5afd2");
  assert.equal(after.metadata[1].preview, "second turn");
  assert.equal(after.metadata[1].turnIndex, 1);
});

test("/undo-turn restores the worktree after confirmation and keeps a safety snapshot", async () => {
  const repo = await setupRepoWithWip();
  const fake = start();
  const { ctx, confirms, notifications } = createFakeCtx({
    cwd: repo,
    userMessage: "let pi edit things",
    confirm: true,
  });

  await fake.emit("session_start", {}, ctx);
  await fake.emit("turn_start", { turnIndex: 0, timestamp: 1_798_029_962_737 }, ctx);
  await fake.emit("tool_call", { toolName: "write", toolCallId: "call-1", input: {} }, ctx);
  await fake.emit("turn_end", { turnIndex: 0 }, ctx);

  // Pi edits the worktree after the snapshot.
  write(repo, "tracked.txt", "pi rewrote\n");
  write(repo, "scratch.txt", "user scratch pi appended\n");
  write(repo, "new_by_pi.txt", "new\n");
  await git(repo, ["rm", "-q", "untouched.txt"]);

  await fake.runCommand("undo-turn", "", ctx);

  assert.equal(confirms.length, 1);
  assert.ok(confirms[0].title.includes("snapshot 0001"));
  assert.ok(confirms[0].message.includes("restore  tracked.txt"));
  assert.ok(confirms[0].message.includes("delete   new_by_pi.txt"));
  assert.ok(confirms[0].message.includes("safety snapshot"));

  assert.equal(read(repo, "tracked.txt"), "user wip\n", "user's pre-mark edit survives");
  assert.equal(read(repo, "scratch.txt"), "user scratch\n", "untracked user file restored");
  assert.equal(read(repo, "untouched.txt"), "base\n", "deleted file restored");
  assert.equal(exists(repo, "new_by_pi.txt"), false, "file created by Pi removed");

  const state = await repoState(repo);
  assert.deepEqual(state.refs, [snapshotRef(1), snapshotRef(2)]);
  assert.equal(state.metadata.length, 2);
  assert.equal(state.metadata[1].kind, "safety");
  assert.equal(state.metadata[1].entryId, null);
  assert.ok(state.metadata[1].preview.includes("before revert of refs/pi/snapshots/0001"));

  const last = notifications[notifications.length - 1];
  assert.ok(last.message.includes("reverted the worktree to snapshot 0001"));
  assert.ok(last.message.includes("/undo-turn #0002"));
});

test("/undo-turn does nothing when the user declines", async () => {
  const repo = await setupRepoWithWip();
  const fake = start();
  const { ctx, notifications } = createFakeCtx({ cwd: repo, confirm: false });

  await fake.emit("session_start", {}, ctx);
  await fake.emit("turn_start", { turnIndex: 0, timestamp: 1000 }, ctx);
  await fake.emit("tool_call", { toolName: "write", toolCallId: "call-1", input: {} }, ctx);
  await fake.emit("turn_end", {}, ctx);
  write(repo, "tracked.txt", "pi rewrote\n");

  await fake.runCommand("undo-turn", "", ctx);

  assert.equal(read(repo, "tracked.txt"), "pi rewrote\n");
  assert.deepEqual((await repoState(repo)).refs, [snapshotRef(1)], "no safety snapshot on cancel");
  assert.ok(notifications[notifications.length - 1].message.includes("cancelled"));
});

test("/undo-turn reports when the worktree already matches", async () => {
  const repo = await setupRepoWithWip();
  const fake = start();
  const { ctx, confirms, notifications } = createFakeCtx({ cwd: repo });

  await fake.emit("session_start", {}, ctx);
  await fake.emit("turn_start", { turnIndex: 0, timestamp: 1000 }, ctx);
  await fake.emit("tool_call", { toolName: "write", toolCallId: "call-1", input: {} }, ctx);
  await fake.emit("turn_end", {}, ctx);

  await fake.runCommand("undo-turn", "", ctx);

  assert.equal(confirms.length, 0);
  assert.ok(notifications[notifications.length - 1].message.includes("Nothing to revert"));
  assert.deepEqual((await repoState(repo)).refs, [snapshotRef(1)]);
});

test("/undo-turn can pick an older turn and explicit ids", async () => {
  const repo = await setupRepoWithWip();
  const fake = start();
  const { ctx } = createFakeCtx({ cwd: repo, confirm: true });

  await fake.emit("session_start", {}, ctx);
  // Turn 1 (first).
  await fake.emit("turn_start", { turnIndex: 0, timestamp: 1000 }, ctx);
  await fake.emit("tool_call", { toolName: "write", toolCallId: "c1", input: {} }, ctx);
  await fake.emit("turn_end", {}, ctx);
  write(repo, "tracked.txt", "after turn 1\n");
  // Turn 2.
  await fake.emit("turn_start", { turnIndex: 1, timestamp: 2000 }, ctx);
  await fake.emit("tool_call", { toolName: "edit", toolCallId: "c2", input: {} }, ctx);
  await fake.emit("turn_end", {}, ctx);
  write(repo, "tracked.txt", "after turn 2\n");

  // "2" = second newest turn = snapshot 0001, whose state has "user wip\n".
  await fake.runCommand("undo-turn", "2", ctx);
  assert.equal(read(repo, "tracked.txt"), "user wip\n");

  // "#0002" is an explicit snapshot id.
  await fake.runCommand("undo-turn", "#0002", ctx);
  assert.equal(read(repo, "tracked.txt"), "after turn 1\n");
});

test("/snapshots lists recorded snapshots and tolerates a clean repo", async () => {
  const repo = await setupRepoWithWip();
  const fake = start();
  const { ctx, notifications } = createFakeCtx({ cwd: repo });

  await fake.emit("session_start", {}, ctx);
  await fake.runCommand("snapshots", "", ctx);
  assert.ok(notifications[notifications.length - 1].message.includes("No snapshots recorded yet"));

  await fake.emit("turn_start", { turnIndex: 0, timestamp: 1_798_029_962_737 }, ctx);
  await fake.emit("tool_call", { toolName: "write", toolCallId: "c1", input: {} }, ctx);
  await fake.emit("turn_end", {}, ctx);

  await fake.runCommand("snapshots", "", ctx);
  const listing = notifications[notifications.length - 1].message;
  assert.ok(listing.includes("Snapshots (1)"));
  assert.ok(listing.includes("#0001"));
  assert.ok(listing.includes("turn 0"));
  assert.ok(listing.includes('"fix the revert bug"'));
});

test("the no-pi-snapshots flag disables automatic snapshots", async () => {
  const repo = await setupRepoWithWip();
  const fake = start({ "no-pi-snapshots": true });
  const { ctx } = createFakeCtx({ cwd: repo });

  await fake.emit("session_start", {}, ctx);
  await fake.emit("turn_start", { turnIndex: 0, timestamp: 1000 }, ctx);
  await fake.emit("tool_call", { toolName: "write", toolCallId: "c1", input: {} }, ctx);
  await fake.emit("turn_end", {}, ctx);

  assert.deepEqual((await repoState(repo)).refs, []);
});

test("outside a git repository the extension stays quiet and commands warn", async () => {
  const plain = mkdtempSync(join(tmpdir(), "zed-pi-plain-"));
  const fake = start();
  const { ctx, notifications } = createFakeCtx({ cwd: plain });

  await fake.emit("session_start", {}, ctx);
  await fake.emit("turn_start", { turnIndex: 0, timestamp: 1000 }, ctx);
  await fake.emit("tool_call", { toolName: "write", toolCallId: "c1", input: {} }, ctx);
  await fake.emit("turn_end", {}, ctx);

  await fake.runCommand("snapshots", "", ctx);
  assert.equal(notifications[notifications.length - 1].level, "warning");

  await fake.runCommand("undo-turn", "", ctx);
  assert.ok(notifications[notifications.length - 1].message.includes("not inside a git repository"));
});

test("/undo-turn without snapshots explains instead of touching files", async () => {
  const repo = await setupRepoWithWip();
  const fake = start();
  const { ctx, notifications } = createFakeCtx({ cwd: repo });

  await fake.emit("session_start", {}, ctx);
  await fake.runCommand("undo-turn", "", ctx);
  assert.equal(notifications[notifications.length - 1].level, "error");
  assert.ok(notifications[notifications.length - 1].message.includes("No snapshots recorded yet"));
  assert.equal(read(repo, "tracked.txt"), "user wip\n");
  assert.ok((await status(repo)).includes("M tracked.txt"));
});

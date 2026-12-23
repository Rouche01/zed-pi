import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { diffSnapshots, parseMetadata, snapshotRef } from "../lib/core.ts";
import {
  applyDiff,
  discoverRepo,
  listSnapshotRefs,
  readMetadata,
  resolveTree,
  snapshotEntries,
  snapshotWorktree,
  updateRef,
  worktreeEntries,
  writeMetadata,
} from "../lib/git.ts";
import { commitAll, exists, git, makeRepo, nodeExec, read, status, write } from "./helpers.ts";

test("discoverRepo finds toplevel, scope and gitdir, and rejects non-repos", async () => {
  const repo = await makeRepo();
  write(repo, "packages/app/main.txt", "hello\n");
  await commitAll(repo);

  const root = await discoverRepo(nodeExec, repo);
  assert.ok(root);
  assert.equal(root.scope, "");
  assert.equal(root.toplevel.endsWith(repo.split("/").pop() as string), true);
  assert.equal(root.gitdir.endsWith("/.git"), true);

  const nested = await discoverRepo(nodeExec, join(repo, "packages/app"));
  assert.ok(nested);
  assert.equal(nested.scope, "packages/app/");

  const plain = mkdtempSync(join(tmpdir(), "zed-pi-not-a-repo-"));
  assert.equal(await discoverRepo(nodeExec, plain), null);
});

test("snapshot captures tracked, untracked and excludes ignored files without touching the index", async () => {
  const repo = await makeRepo();
  write(repo, ".gitignore", "*.log\n");
  write(repo, "tracked.txt", "base\n");
  await commitAll(repo);
  write(repo, "tracked.txt", "changed\n");
  write(repo, "untracked.txt", "user scratch\n");
  write(repo, "nested/deep.txt", "deep\n");
  write(repo, "ignored.log", "ignore me\n");

  const discovered = await discoverRepo(nodeExec, repo);
  assert.ok(discovered);
  const before = await status(repo);
  const indexBefore = await git(repo, ["ls-files"]);

  const tree = await snapshotWorktree(nodeExec, discovered);
  assert.match(tree, /^[0-9a-f]{40}$/);

  const paths = (await git(repo, ["ls-tree", "-r", "--name-only", tree])).trim().split("\n").sort();
  assert.deepEqual(paths, [".gitignore", "nested/deep.txt", "tracked.txt", "untracked.txt"]);
  assert.equal(await status(repo), before, "snapshotting must not change status");
  assert.equal(await git(repo, ["ls-files"]), indexBefore, "snapshotting must not touch the index");

  // Same worktree state -> same tree id (content addressed).
  assert.equal(await snapshotWorktree(nodeExec, discovered), tree);
});

test("diff and applyDiff restore the exact pre-snapshot worktree", async () => {
  const repo = await makeRepo();
  write(repo, "tracked.txt", "base\n");
  write(repo, "untouched.txt", "base\n");
  await commitAll(repo);
  write(repo, "tracked.txt", "user wip\n");
  write(repo, "scratch.txt", "user scratch\n");

  const discovered = await discoverRepo(nodeExec, repo);
  assert.ok(discovered);
  const tree = await snapshotWorktree(nodeExec, discovered);
  await updateRef(nodeExec, discovered, snapshotRef(1), tree);
  const preMarkStatus = await status(repo);

  // Simulated turn by the agent.
  write(repo, "tracked.txt", "pi rewrote\n");
  write(repo, "scratch.txt", "user scratch pi appended\n");
  write(repo, "new_by_pi.txt", "new\n");
  write(repo, "staged_by_pi.txt", "staged\n");
  await git(repo, ["add", "staged_by_pi.txt"]);
  await git(repo, ["rm", "-q", "untouched.txt"]);

  const snapshot = await snapshotEntries(nodeExec, discovered, snapshotRef(1));
  const current = await worktreeEntries(nodeExec, discovered);
  const diff = diffSnapshots(snapshot, current, discovered.scope);
  assert.deepEqual(diff.restore, ["scratch.txt", "tracked.txt", "untouched.txt"]);
  assert.deepEqual(diff.delete, ["new_by_pi.txt", "staged_by_pi.txt"]);

  await applyDiff(nodeExec, discovered, await resolveTree(nodeExec, discovered, snapshotRef(1)), diff);

  assert.equal(read(repo, "tracked.txt"), "user wip\n");
  assert.equal(read(repo, "scratch.txt"), "user scratch\n");
  assert.equal(read(repo, "untouched.txt"), "base\n");
  assert.equal(exists(repo, "new_by_pi.txt"), false);
  assert.equal(exists(repo, "staged_by_pi.txt"), false);

  // The worktree matches the mark; the real index is intentionally left alone,
  // so the staged delete Pi made stays staged (documented limit).
  assert.ok(preMarkStatus.includes("M tracked.txt"));
  const postStatus = await status(repo);
  assert.ok(postStatus.includes(" M tracked.txt"));
  assert.ok(postStatus.includes("D  untouched.txt"), "index staging is not rolled back");
  assert.ok(!postStatus.includes("new_by_pi.txt"));
  assert.ok(!postStatus.includes("staged_by_pi.txt"));
});

test("metadata blob round-trips through refs/pi/meta and keeps status clean", async () => {
  const repo = await makeRepo();
  write(repo, "tracked.txt", "base\n");
  await commitAll(repo);
  const discovered = await discoverRepo(nodeExec, repo);
  assert.ok(discovered);

  assert.deepEqual(await readMetadata(nodeExec, discovered), []);

  const entry = {
    ref: snapshotRef(1),
    kind: "turn" as const,
    sessionId: "session-1",
    entryId: "8bb3e7c8",
    turnIndex: 0,
    timestamp: 1_798_029_962_737,
    scope: "",
    preview: "fix the revert bug",
  };
  await writeMetadata(nodeExec, discovered, [entry]);

  const readBack = await readMetadata(nodeExec, discovered);
  assert.equal(readBack.length, 1);
  assert.deepEqual(readBack[0], entry);
  assert.equal((await status(repo)).trim(), "", "writing metadata must not dirty the worktree");

  const metaObject = await git(repo, ["cat-file", "-t", "refs/pi/meta"]);
  assert.equal(metaObject.trim(), "blob");

  // Second write replaces the blob; both entries survive.
  await writeMetadata(nodeExec, discovered, [entry, { ...entry, ref: snapshotRef(2), preview: "second" }]);
  const both = await readMetadata(nodeExec, discovered);
  assert.equal(both.length, 2);
  assert.equal(both[1].preview, "second");
  assert.ok(parseMetadata(await git(repo, ["cat-file", "blob", "refs/pi/meta"])).length === 2);
});

test("snapshots are limited to the worktree scope", async () => {
  const repo = await makeRepo();
  write(repo, "packages/app/a.txt", "base\n");
  write(repo, "root.txt", "base\n");
  await commitAll(repo);

  const subdir = join(repo, "packages/app");
  const discovered = await discoverRepo(nodeExec, subdir);
  assert.ok(discovered);
  assert.equal(discovered.scope, "packages/app/");

  const tree = await snapshotWorktree(nodeExec, discovered);
  const paths = (await git(repo, ["ls-tree", "-r", "--name-only", tree])).trim().split("\n");
  assert.deepEqual(paths, ["packages/app/a.txt"]);

  write(repo, "root.txt", "user changed root\n");
  write(repo, "packages/app/a.txt", "pi changed\n");
  write(repo, "packages/app/pi_new.txt", "new\n");
  write(repo, "root_new.txt", "outside\n");

  const snapshot = await snapshotEntries(nodeExec, discovered, tree);
  const current = await worktreeEntries(nodeExec, discovered);
  const diff = diffSnapshots(snapshot, current, discovered.scope);
  assert.deepEqual(diff.restore, ["packages/app/a.txt"]);
  assert.deepEqual(diff.delete, ["packages/app/pi_new.txt"]);

  await applyDiff(nodeExec, discovered, tree, diff);
  assert.equal(read(repo, "packages/app/a.txt"), "base\n");
  assert.equal(exists(repo, "packages/app/pi_new.txt"), false);
  assert.equal(read(repo, "root.txt"), "user changed root\n", "out-of-scope edits must survive");
  assert.equal(exists(repo, "root_new.txt"), true, "out-of-scope new files must survive");
});

test("listSnapshotRefs returns only snapshot refs", async () => {
  const repo = await makeRepo();
  write(repo, "a.txt", "base\n");
  await commitAll(repo);
  const discovered = await discoverRepo(nodeExec, repo);
  assert.ok(discovered);

  const tree = await snapshotWorktree(nodeExec, discovered);
  await updateRef(nodeExec, discovered, snapshotRef(2), tree);
  assert.deepEqual(await listSnapshotRefs(nodeExec, discovered), ["refs/pi/snapshots/0002"]);
});

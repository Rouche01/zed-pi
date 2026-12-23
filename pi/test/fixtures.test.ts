// Fixture tests shared with the Rust suite (`src/fixture_tests.rs`).
// Each case in `fixtures/cases.json` is rebuilt as a real scratch git
// repository and driven through the production TypeScript recipes.

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import {
  META_REF,
  diffSnapshots,
  formatDiff,
  nextSnapshotId,
  parseMetadata,
  resolveTarget,
  snapshotRef,
} from "../lib/core.ts";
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
} from "../lib/git.ts";
import { commitAll, exists, git, makeRepo, nodeExec, read, write } from "./helpers.ts";

interface FixtureOps {
  write?: Record<string, string>;
  delete?: string[];
  stage?: string[];
  rm?: string[];
}

interface FixtureCase {
  name: string;
  description: string;
  scope: string;
  initial: Record<string, string>;
  preMark?: FixtureOps;
  postMark?: FixtureOps;
  expected: {
    snapshot: {
      id: number;
      ref: string;
      tree: string;
      entries: Record<string, string>;
    };
    diff: { restore: string[]; delete: string[] };
    preview: string;
    files: Record<string, string>;
    absent: string[];
    status: string;
  };
}

interface FixturesFile {
  version: number;
  cases: FixtureCase[];
  metadata: {
    description: string;
    blob: string;
    refs: string[];
    expected: {
      entries: Array<{
        ref: string;
        kind: string;
        entryId: string | null;
        turnIndex: number | null;
        timestamp: number;
        preview: string;
      }>;
      defaultTarget: { id: number; ref: string };
      explicitTarget: { id: number; ref: string };
    };
  };
}

const fixtures = JSON.parse(
  readFileSync(new URL("../../fixtures/cases.json", import.meta.url), "utf8"),
) as FixturesFile;

async function applyOps(root: string, ops: FixtureOps | undefined): Promise<void> {
  if (!ops) return;
  for (const [relPath, content] of Object.entries(ops.write ?? {})) write(root, relPath, content);
  for (const relPath of ops.delete ?? []) unlinkSync(join(root, relPath));
  for (const relPath of ops.stage ?? []) await git(root, ["add", "--", relPath]);
  for (const relPath of ops.rm ?? []) await git(root, ["rm", "-q", "--", relPath]);
}

async function postRevertStatus(root: string): Promise<string> {
  return (await git(root, ["status", "--porcelain=v1", "-uall"])).replace(/\n+$/, "");
}

async function runFixtureCase(fixture: FixtureCase): Promise<void> {
  const name = fixture.name;
  const repo = await makeRepo("zed-pi-fixture-", ["--object-format=sha1"]);
  try {
    for (const [relPath, content] of Object.entries(fixture.initial)) {
      write(repo, relPath, content);
    }
    await commitAll(repo);
    await applyOps(repo, fixture.preMark);

    const workdir = fixture.scope === "" ? repo : join(repo, fixture.scope);
    const discovered = await discoverRepo(nodeExec, workdir);
    assert.ok(discovered, `${name}: repository should be discovered`);
    assert.equal(discovered.scope, fixture.scope, `${name}: discovered scope`);

    const expected = fixture.expected;
    const refs = await listSnapshotRefs(nodeExec, discovered);
    const id = nextSnapshotId(refs);
    assert.equal(id, expected.snapshot.id, `${name}: snapshot id`);
    const ref = snapshotRef(id);
    assert.equal(ref, expected.snapshot.ref, `${name}: snapshot ref`);

    const tree = await snapshotWorktree(nodeExec, discovered);
    assert.equal(tree, expected.snapshot.tree, `${name}: snapshot tree id`);
    await updateRef(nodeExec, discovered, ref, tree);
    assert.deepEqual(await listSnapshotRefs(nodeExec, discovered), [ref], `${name}: snapshot refs`);

    const snapshot = await snapshotEntries(nodeExec, discovered, ref);
    const actualEntries = Object.fromEntries(
      snapshot.filter((entry) => !entry.isGitlink).map((entry) => [entry.path, entry.oid]),
    );
    assert.deepEqual(actualEntries, expected.snapshot.entries, `${name}: snapshot entries`);

    await applyOps(repo, fixture.postMark);

    const current = await worktreeEntries(nodeExec, discovered);
    const diff = diffSnapshots(snapshot, current, discovered.scope);
    assert.deepEqual(diff.restore, expected.diff.restore, `${name}: restore list`);
    assert.deepEqual(diff.delete, expected.diff.delete, `${name}: delete list`);
    assert.equal(formatDiff(diff), expected.preview, `${name}: formatted preview text`);

    const resolvedTree = await resolveTree(nodeExec, discovered, ref);
    assert.equal(resolvedTree, expected.snapshot.tree, `${name}: resolved snapshot tree`);
    await applyDiff(nodeExec, discovered, resolvedTree, diff);

    for (const [relPath, content] of Object.entries(expected.files)) {
      assert.equal(read(repo, relPath), content, `${name}: content of ${relPath} after revert`);
    }
    for (const relPath of expected.absent) {
      assert.equal(exists(repo, relPath), false, `${name}: ${relPath} must be absent after revert`);
    }
    assert.equal(await postRevertStatus(repo), expected.status, `${name}: post-revert git status`);
  } finally {
    rmSync(repo, { recursive: true, force: true });
  }
}

for (const fixture of fixtures.cases) {
  test(`fixture case: ${fixture.name}`, async () => {
    await runFixtureCase(fixture);
  });
}

test("metadata blob matches shared expectations", async () => {
  const metadata = fixtures.metadata;
  const entries = parseMetadata(metadata.blob);
  assert.equal(entries.length, metadata.expected.entries.length, "metadata entry count");
  entries.forEach((entry, index) => {
    const expected = metadata.expected.entries[index];
    assert.equal(entry.ref, expected.ref, `entry ${index}: ref`);
    assert.equal(entry.kind, expected.kind, `entry ${index}: kind`);
    assert.equal(entry.entryId, expected.entryId, `entry ${index}: entryId`);
    assert.equal(entry.turnIndex, expected.turnIndex, `entry ${index}: turnIndex`);
    assert.equal(entry.timestamp, expected.timestamp, `entry ${index}: timestamp`);
    assert.equal(entry.preview, expected.preview, `entry ${index}: preview`);
  });

  const defaultTarget = resolveTarget("", entries, metadata.refs);
  assert.equal(defaultTarget.ok, true, "default target should resolve");
  if (defaultTarget.ok) {
    assert.equal(defaultTarget.target.id, metadata.expected.defaultTarget.id, "default target id");
    assert.equal(
      defaultTarget.target.ref,
      metadata.expected.defaultTarget.ref,
      "default target ref",
    );
  }

  const explicit = resolveTarget("#0003", entries, metadata.refs);
  assert.equal(explicit.ok, true, "explicit target should resolve");
  if (explicit.ok) {
    assert.equal(explicit.target.id, metadata.expected.explicitTarget.id, "explicit target id");
    assert.equal(explicit.target.ref, metadata.expected.explicitTarget.ref, "explicit target ref");
  }

  // Read the same blob back through refs/pi/meta using real git.
  const repo = await makeRepo("zed-pi-fixture-meta-", ["--object-format=sha1"]);
  try {
    write(repo, "tracked.txt", "base\n");
    await commitAll(repo);
    const discovered = await discoverRepo(nodeExec, repo);
    assert.ok(discovered, "metadata repository should be discovered");
    const metaFile = join(repo, ".git", "fixture-meta.json");
    writeFileSync(metaFile, metadata.blob, "utf8");
    const blobOid = (await git(repo, ["hash-object", "-w", metaFile])).trim();
    unlinkSync(metaFile);
    await git(repo, ["update-ref", META_REF, blobOid]);
    const readBack = await readMetadata(nodeExec, discovered);
    assert.deepEqual(readBack, entries, "git metadata reader matches parsed blob");
  } finally {
    rmSync(repo, { recursive: true, force: true });
  }
});

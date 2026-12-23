import test from "node:test";
import assert from "node:assert/strict";

import {
  MAX_METADATA_ENTRIES,
  describeTarget,
  diffSnapshots,
  formatDiff,
  formatSnapshotList,
  latestSnapshotId,
  makePreview,
  nextSnapshotId,
  padId,
  parseLsFiles,
  parseLsTree,
  parseMetadata,
  parseRefId,
  pruneMetadata,
  resolveTarget,
  serializeMetadata,
  snapshotIds,
  snapshotRef,
  userMessagePreview,
  type MetadataEntry,
} from "../lib/core.ts";

const NUL = "\0";

function entry(path: string, oid: string, isGitlink = false) {
  return { path, oid, isGitlink };
}

function meta(ref: string, overrides: Partial<MetadataEntry> = {}): MetadataEntry {
  return {
    ref,
    kind: "turn",
    sessionId: "session-1",
    entryId: "8bb3e7c8",
    turnIndex: 0,
    timestamp: 1_798_029_962_737,
    scope: "",
    preview: "fix the revert bug",
    ...overrides,
  };
}

test("parses a tree listing with spaces and gitlinks", () => {
  const stdout = [
    "100644 blob aaa\tone.txt",
    "100644 blob bbb\tdir/two words.txt",
    "160000 commit ddd\tvendor/sub",
  ].join(NUL);

  const entries = parseLsTree(stdout);
  assert.equal(entries.length, 3);
  assert.deepEqual(entries[0], entry("one.txt", "aaa"));
  assert.deepEqual(entries[1], entry("dir/two words.txt", "bbb"));
  assert.equal(entries[2].isGitlink, true);
  assert.equal(entries[2].oid, "ddd");
});

test("parses an index listing and skips malformed records", () => {
  const stdout = ["100644 ccc 0\tone.txt", "no-tab-here", ""].join(NUL);
  const entries = parseLsFiles(stdout);
  assert.deepEqual(entries, [entry("one.txt", "ccc")]);
});

test("diff: restores modified/deleted and deletes created paths", () => {
  const snapshot = [
    entry("modified.txt", "old-mod"),
    entry("deleted.txt", "old-del"),
    entry("kept.txt", "same"),
  ];
  const current = [
    entry("modified.txt", "new-mod"),
    entry("kept.txt", "same"),
    entry("created.txt", "new-file"),
  ];

  const diff = diffSnapshots(snapshot, current, "");
  assert.deepEqual(diff.restore, ["deleted.txt", "modified.txt"]);
  assert.deepEqual(diff.delete, ["created.txt"]);
});

test("diff: respects scope and ignores gitlinks", () => {
  const snapshot = [
    entry("packages/app/a.txt", "1"),
    entry("packages/other/b.txt", "2"),
    entry("vendor/sub", "old", true),
  ];
  const current = [
    entry("packages/app/a.txt", "changed"),
    entry("packages/other/b.txt", "changed"),
    entry("packages/app/new.txt", "3"),
    entry("packages/other/new.txt", "4"),
    entry("vendor/sub", "new", true),
  ];

  const diff = diffSnapshots(snapshot, current, "packages/app/");
  assert.deepEqual(diff.restore, ["packages/app/a.txt"]);
  assert.deepEqual(diff.delete, ["packages/app/new.txt"]);
});

test("preview text matches the Zed extension formatting", () => {
  const text = formatDiff({ restore: ["src/lib.rs"], delete: ["notes/tmp.txt"] });
  assert.equal(text, "  restore  src/lib.rs\n  delete   notes/tmp.txt");
});

test("snapshot ids are zero padded, sequential and tolerate junk refs", () => {
  assert.equal(snapshotRef(1), "refs/pi/snapshots/0001");
  assert.equal(snapshotRef(42), "refs/pi/snapshots/0042");
  assert.equal(parseRefId("refs/pi/snapshots/0042"), 42);
  assert.equal(parseRefId("refs/pi/meta"), null);
  assert.equal(parseRefId("refs/pi/snapshots/not-a-number"), null);
  assert.equal(padId(7), "0007");

  const refs = [
    "refs/pi/snapshots/0001",
    "refs/pi/snapshots/0002",
    "refs/pi/snapshots/junk",
    "refs/heads/main",
  ];
  assert.deepEqual(snapshotIds(refs), [1, 2]);
  assert.equal(latestSnapshotId(refs), 2);
  assert.equal(nextSnapshotId(refs), 3);
  assert.equal(nextSnapshotId([]), 1);
  assert.equal(latestSnapshotId([]), null);
});

test("preview collapses whitespace and caps at 60 characters", () => {
  assert.equal(makePreview("  hello\n\n  world\t"), "hello world");
  assert.equal(makePreview(""), "");
  assert.equal(makePreview(undefined), "");
  const long = "x".repeat(80);
  assert.equal(makePreview(long).length, 60);
});

test("user message preview handles string and block content", () => {
  assert.equal(
    userMessagePreview({ message: { role: "user", content: "  fix the revert bug " } }),
    "fix the revert bug",
  );
  assert.equal(
    userMessagePreview({
      message: { role: "user", content: [{ type: "text", text: "part one" }, { type: "image" }, { type: "text", text: "part two" }] },
    }),
    "part one part two",
  );
  assert.equal(userMessagePreview({ message: { role: "assistant", content: "nope" } }), "");
  assert.equal(userMessagePreview(null), "");
});

test("metadata parsing is tolerant", () => {
  assert.deepEqual(parseMetadata(null), []);
  assert.deepEqual(parseMetadata(""), []);
  assert.deepEqual(parseMetadata("not json"), []);
  assert.deepEqual(parseMetadata('{"version":99,"entries":[]}'), []);
  assert.deepEqual(parseMetadata('{"version":1,"entries":"nope"}'), []);

  const entries = parseMetadata(
    JSON.stringify({
      version: 1,
      entries: [
        { ref: "refs/pi/snapshots/0001", kind: "turn", preview: "hello", extra: "ignored" },
        { ref: "refs/pi/snapshots/bad", kind: "turn" },
      ],
    }),
  );
  assert.equal(entries.length, 1);
  assert.equal(entries[0].preview, "hello");
  assert.equal(entries[0].kind, "turn");
  assert.equal(entries[0].sessionId, null);
  assert.equal(entries[0].turnIndex, null);
  assert.equal(entries[0].timestamp, 0);
});

test("metadata serialisation round-trips and prunes to 50 entries", () => {
  const entries = Array.from({ length: MAX_METADATA_ENTRIES + 5 }, (_, index) =>
    meta(snapshotRef(index + 1), { preview: `turn ${index + 1}` }),
  );
  const serialised = serializeMetadata(entries);
  const parsed = parseMetadata(serialised);

  assert.equal(parsed.length, MAX_METADATA_ENTRIES);
  assert.equal(parsed[0].preview, "turn 6");
  assert.equal(parsed[parsed.length - 1].preview, `turn ${MAX_METADATA_ENTRIES + 5}`);
  assert.equal(pruneMetadata(entries, 2).length, 2);
});

test("resolveTarget: default picks the newest turn, not a safety snapshot", () => {
  const refs = [snapshotRef(1), snapshotRef(2), snapshotRef(3)];
  const entries = [
    meta(snapshotRef(1), { turnIndex: 0 }),
    meta(snapshotRef(2), { turnIndex: 1 }),
    meta(snapshotRef(3), { kind: "safety", entryId: null, turnIndex: null }),
  ];

  const resolution = resolveTarget("", entries, refs);
  assert.equal(resolution.ok, true);
  if (resolution.ok) {
    assert.equal(resolution.target.ref, snapshotRef(2));
    assert.equal(resolution.target.id, 2);
  }
});

test("resolveTarget: default falls back to the newest ref without metadata", () => {
  const refs = [snapshotRef(1), snapshotRef(2)];
  const resolution = resolveTarget("", [], refs);
  assert.equal(resolution.ok, true);
  if (resolution.ok) {
    assert.equal(resolution.target.ref, snapshotRef(2));
    assert.equal(resolution.target.entry, null);
  }
});

test("resolveTarget: turn numbers count back and #id selects any snapshot", () => {
  const refs = [snapshotRef(1), snapshotRef(2), snapshotRef(3)];
  const entries = [
    meta(snapshotRef(1), { turnIndex: 0, preview: "first" }),
    meta(snapshotRef(2), { turnIndex: 1, preview: "second" }),
    meta(snapshotRef(3), { kind: "safety", entryId: null, preview: "before revert" }),
  ];

  const turn1 = resolveTarget("1", entries, refs);
  assert.equal(turn1.ok, true);
  if (turn1.ok) assert.equal(turn1.target.ref, snapshotRef(2));

  const turn2 = resolveTarget("2", entries, refs);
  assert.equal(turn2.ok, true);
  if (turn2.ok) assert.equal(turn2.target.ref, snapshotRef(1));

  const explicit = resolveTarget("#0003", entries, refs);
  assert.equal(explicit.ok, true);
  if (explicit.ok) assert.equal(explicit.target.ref, snapshotRef(3));
});

test("resolveTarget: rejects bad input with explanations", () => {
  const refs = [snapshotRef(1)];
  const entries = [meta(snapshotRef(1))];

  const cases: Array<[string, string]> = [
    ["3", "Turn 3 not found"],
    ["0", "start at 1"],
    ["#0099", "does not exist"],
    ["#abc", "Expected a snapshot id"],
    ["whatever", "Unrecognised argument"],
  ];
  for (const [args, hint] of cases) {
    const resolution = resolveTarget(args, entries, refs);
    assert.equal(resolution.ok, false, `${args} should fail`);
    if (!resolution.ok) assert.ok(resolution.error.includes(hint), `${args} -> ${resolution.error}`);
  }

  const empty = resolveTarget("", [], []);
  assert.equal(empty.ok, false);
  if (!empty.ok) assert.ok(empty.error.includes("No snapshots recorded yet"));
});

test("describeTarget and formatSnapshotList produce readable labels", () => {
  const refs = [snapshotRef(1), snapshotRef(2), snapshotRef(3)];
  const entries = [
    meta(snapshotRef(1), { preview: "first turn" }),
    meta(snapshotRef(2), { kind: "safety", preview: "before revert of refs/pi/snapshots/0001", entryId: null, turnIndex: null }),
  ];

  const label = describeTarget({ ref: snapshotRef(1), id: 1, entry: entries[0] });
  assert.ok(label.includes("snapshot 0001"));
  assert.ok(label.includes('"first turn"'));
  assert.equal(describeTarget({ ref: snapshotRef(3), id: 3, entry: null }), "snapshot 0003");

  const list = formatSnapshotList(entries, refs);
  assert.ok(list.includes("Snapshots (3)"));
  assert.ok(list.includes("#0001"));
  assert.ok(list.includes("#0002  safety"));
  assert.ok(list.includes("#0003  (no metadata)"));

  const emptyList = formatSnapshotList([], []);
  assert.ok(emptyList.includes("No snapshots recorded yet"));
});

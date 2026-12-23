import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import zedPiSnapshots from "../extensions/pi-snapshots.ts";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(here, "../..");

test("the extension module loads and exports a factory", () => {
  assert.equal(typeof zedPiSnapshots, "function");
  assert.doesNotThrow(() => zedPiSnapshots({} as never));
});

test("the root package.json pi manifest points at the extension file", () => {
  const manifest = JSON.parse(readFileSync(resolve(repoRoot, "package.json"), "utf8"));
  assert.ok(Array.isArray(manifest.pi?.extensions), "pi.extensions must be an array");
  assert.ok(manifest.pi.extensions.length > 0);

  for (const entry of manifest.pi.extensions) {
    assert.ok(
      existsSync(resolve(repoRoot, entry)),
      `pi manifest entry must exist: ${entry}`,
    );
  }
});

test("the pi package manifest points at the same extension file", () => {
  const manifest = JSON.parse(readFileSync(resolve(here, "../package.json"), "utf8"));
  const entries: string[] = manifest.pi?.extensions ?? [];
  assert.deepEqual(entries, ["./extensions/pi-snapshots.ts"]);
  assert.ok(existsSync(resolve(here, "..", entries[0])));
});

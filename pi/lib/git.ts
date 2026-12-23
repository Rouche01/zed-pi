// Git commands implementing docs/snapshot-format.md for the Pi extension.
// The exec function is injected so tests can drive real git via Node's
// child_process while the extension passes `pi.exec`.

import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import {
  META_REF,
  parseLsFiles,
  parseLsTree,
  parseMetadata,
  serializeMetadata,
  SNAPSHOT_REF_PREFIX,
  type FileEntry,
  type MetadataEntry,
  type SnapshotDiff,
} from "./core.ts";

export interface ExecResult {
  stdout: string;
  stderr: string;
  code: number;
  killed?: boolean;
  truncated?: boolean;
}

export type Exec = (
  command: string,
  args: string[],
  options?: { cwd?: string },
) => Promise<ExecResult>;

export interface Repo {
  toplevel: string;
  scope: string;
  gitdir: string;
}

export class GitFailure extends Error {
  readonly args: string[];
  readonly result: ExecResult;

  constructor(args: string[], result: ExecResult) {
    super(`git ${args.join(" ")} failed (${result.code}): ${result.stderr.trim()}`);
    this.name = "GitFailure";
    this.args = args;
    this.result = result;
  }
}

function trimNewlines(text: string): string {
  return text.replace(/[\r\n]+$/, "");
}

async function runGit(
  exec: Exec,
  toplevel: string,
  args: string[],
  options: { allowFailure?: boolean } = {},
): Promise<ExecResult> {
  const result = await exec("git", ["-C", toplevel, ...args], { cwd: toplevel });
  if (result.code !== 0 && !options.allowFailure) throw new GitFailure(args, result);
  return result;
}

// `pi.exec` has no env option, so the throwaway index is passed through `sh`
// using positional parameters (no shell quoting of paths).
const INDEX_SCRIPT = 'idx=$1; top=$2; shift 2; GIT_INDEX_FILE="$idx" exec git -C "$top" "$@"';

async function runGitWithIndex(
  exec: Exec,
  repo: Repo,
  args: string[],
): Promise<ExecResult> {
  const index = join(repo.gitdir, "pi-snapshot-index");
  const result = await exec(
    "sh",
    ["-c", INDEX_SCRIPT, "sh", index, repo.toplevel, ...args],
    { cwd: repo.toplevel },
  );
  if (result.code !== 0) throw new GitFailure(args, result);
  return result;
}

function pathspec(repo: Repo): string {
  return repo.scope === "" ? "." : repo.scope;
}

/** Locate the repository for `cwd`; null when `cwd` is not in a git repo. */
export async function discoverRepo(exec: Exec, cwd: string): Promise<Repo | null> {
  const toplevelResult = await exec("git", ["-C", cwd, "rev-parse", "--show-toplevel"], { cwd });
  if (toplevelResult.code !== 0) return null;
  const toplevel = trimNewlines(toplevelResult.stdout);
  const scope = trimNewlines(
    (await exec("git", ["-C", cwd, "rev-parse", "--show-prefix"], { cwd })).stdout,
  );
  const gitdir = trimNewlines(
    (await runGit(exec, toplevel, ["rev-parse", "--absolute-git-dir"])).stdout,
  );
  return { toplevel, scope, gitdir };
}

/** Snapshot the worktree of `repo.scope` into a tree object; returns the tree id. */
export async function snapshotWorktree(exec: Exec, repo: Repo): Promise<string> {
  await runGitWithIndex(exec, repo, ["read-tree", "--empty"]);
  await runGitWithIndex(exec, repo, ["add", "-A", "--", pathspec(repo)]);
  const written = await runGitWithIndex(exec, repo, ["write-tree"]);
  return trimNewlines(written.stdout);
}

export async function listSnapshotRefs(exec: Exec, repo: Repo): Promise<string[]> {
  const result = await runGit(exec, repo.toplevel, [
    "for-each-ref",
    "--format=%(refname)",
    SNAPSHOT_REF_PREFIX,
  ]);
  return result.stdout
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "");
}

export async function snapshotEntries(exec: Exec, repo: Repo, ref: string): Promise<FileEntry[]> {
  const result = await runGit(exec, repo.toplevel, ["ls-tree", "-r", "-z", ref]);
  return parseLsTree(result.stdout);
}

export async function worktreeEntries(exec: Exec, repo: Repo): Promise<FileEntry[]> {
  await runGitWithIndex(exec, repo, ["read-tree", "--empty"]);
  await runGitWithIndex(exec, repo, ["add", "-A", "--", pathspec(repo)]);
  const listed = await runGitWithIndex(exec, repo, ["ls-files", "-s", "-z"]);
  return parseLsFiles(listed.stdout);
}

export async function resolveTree(exec: Exec, repo: Repo, ref: string): Promise<string> {
  const result = await runGit(exec, repo.toplevel, ["rev-parse", ref]);
  return trimNewlines(result.stdout);
}

export async function updateRef(exec: Exec, repo: Repo, ref: string, oid: string): Promise<void> {
  await runGit(exec, repo.toplevel, ["update-ref", ref, oid]);
}

export async function readMetadata(exec: Exec, repo: Repo): Promise<MetadataEntry[]> {
  const result = await runGit(exec, repo.toplevel, ["cat-file", "blob", META_REF], {
    allowFailure: true,
  });
  if (result.code !== 0) return [];
  return parseMetadata(result.stdout);
}

/** Replace the metadata blob atomically; temp file stays out of the worktree. */
export async function writeMetadata(
  exec: Exec,
  repo: Repo,
  entries: MetadataEntry[],
): Promise<void> {
  const dir = mkdtempSync(join(tmpdir(), "zed-pi-meta-"));
  try {
    const file = join(dir, "meta.json");
    writeFileSync(file, serializeMetadata(entries), "utf8");
    const hashed = await runGit(exec, repo.toplevel, ["hash-object", "-w", file]);
    const blob = trimNewlines(hashed.stdout);
    await runGit(exec, repo.toplevel, ["update-ref", META_REF, blob]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** Apply a diff: restore paths from `tree`, remove paths created since then. */
export async function applyDiff(
  exec: Exec,
  repo: Repo,
  tree: string,
  diff: SnapshotDiff,
): Promise<void> {
  if (diff.restore.length > 0) {
    await runGit(exec, repo.toplevel, [
      "restore",
      "--source",
      tree,
      "--worktree",
      "--",
      ...diff.restore,
    ]);
  }
  if (diff.delete.length > 0) {
    const listed = await runGit(exec, repo.toplevel, ["ls-files", "-z", "--", ...diff.delete]);
    const tracked = new Set(listed.stdout.split("\0").filter((path) => path !== ""));
    const trackedDeletes = diff.delete.filter((path) => tracked.has(path));
    const untrackedDeletes = diff.delete.filter((path) => !tracked.has(path));
    if (trackedDeletes.length > 0) {
      await runGit(exec, repo.toplevel, ["rm", "-f", "--", ...trackedDeletes]);
    }
    if (untrackedDeletes.length > 0) {
      await runGit(exec, repo.toplevel, ["clean", "-f", "-d", "--", ...untrackedDeletes]);
    }
  }
}

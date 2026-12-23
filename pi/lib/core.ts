// Pure logic shared by the Pi extension: parsers for git listings, snapshot
// diffing, metadata handling and target resolution. No git or Pi API calls in
// here so the rules from docs/snapshot-format.md can be unit-tested directly.

export const SNAPSHOT_REF_PREFIX = "refs/pi/snapshots/";
export const META_REF = "refs/pi/meta";
export const METADATA_VERSION = 1;
export const MAX_METADATA_ENTRIES = 50;
export const PREVIEW_MAX_CHARS = 60;
export const MUTATING_TOOLS: ReadonlySet<string> = new Set(["edit", "write", "bash"]);

export interface FileEntry {
  path: string;
  oid: string;
  isGitlink: boolean;
}

export interface SnapshotDiff {
  restore: string[];
  delete: string[];
}

export type SnapshotKind = "turn" | "safety" | "manual";

export interface MetadataEntry {
  ref: string;
  kind: SnapshotKind;
  sessionId: string | null;
  entryId: string | null;
  turnIndex: number | null;
  timestamp: number;
  scope: string;
  preview: string;
}

export interface ResolvedTarget {
  ref: string;
  id: number;
  entry: MetadataEntry | null;
}

export type TargetResolution =
  | { ok: true; target: ResolvedTarget }
  | { ok: false; error: string };

const ZERO = "0";

export function padId(id: number): string {
  return String(id).padStart(4, ZERO);
}

export function snapshotRef(id: number): string {
  return `${SNAPSHOT_REF_PREFIX}${padId(id)}`;
}

export function parseRefId(ref: string): number | null {
  if (!ref.startsWith(SNAPSHOT_REF_PREFIX)) return null;
  const raw = ref.slice(SNAPSHOT_REF_PREFIX.length);
  if (!/^\d+$/.test(raw)) return null;
  return Number(raw);
}

/** Snapshot ids present among `refs`, ascending. Non-numeric refs are ignored. */
export function snapshotIds(refs: string[]): number[] {
  return refs
    .map(parseRefId)
    .filter((id): id is number => id !== null)
    .sort((a, b) => a - b);
}

export function latestSnapshotId(refs: string[]): number | null {
  const ids = snapshotIds(refs);
  return ids.length === 0 ? null : ids[ids.length - 1];
}

export function nextSnapshotId(refs: string[]): number {
  const latest = latestSnapshotId(refs);
  return latest === null ? 1 : latest + 1;
}

// --- git listing parsers -------------------------------------------------

/** Parse `git ls-tree -r -z <tree>`: `<mode> <type> <oid>\t<path>\0`. */
export function parseLsTree(stdout: string): FileEntry[] {
  return parseOidTable(stdout, 2);
}

/** Parse `git ls-files -s -z`: `<mode> <oid> <stage>\t<path>\0`. */
export function parseLsFiles(stdout: string): FileEntry[] {
  return parseOidTable(stdout, 1);
}

function parseOidTable(stdout: string, oidIndex: number): FileEntry[] {
  const entries: FileEntry[] = [];
  for (const record of stdout.split("\0")) {
    if (record === "") continue;
    const tab = record.indexOf("\t");
    if (tab === -1) continue;
    const fields = record.slice(0, tab).split(" ");
    const oid = fields[oidIndex];
    if (fields[0] === undefined || oid === undefined) continue;
    entries.push({
      path: record.slice(tab + 1),
      oid,
      isGitlink: fields[0] === "160000",
    });
  }
  return entries;
}

export function diffSnapshots(snapshot: FileEntry[], current: FileEntry[], scope: string): SnapshotDiff {
  const inScope = (path: string) => scope === "" || path.startsWith(scope);
  const snapshotInScope = snapshot.filter((entry) => !entry.isGitlink && inScope(entry.path));
  const currentInScope = current.filter((entry) => !entry.isGitlink && inScope(entry.path));

  const currentByPath = new Map(currentInScope.map((entry) => [entry.path, entry.oid]));
  const snapshotPaths = new Set(snapshotInScope.map((entry) => entry.path));

  const restore = snapshotInScope
    .filter((entry) => currentByPath.get(entry.path) !== entry.oid)
    .map((entry) => entry.path);
  const del = currentInScope
    .filter((entry) => !snapshotPaths.has(entry.path))
    .map((entry) => entry.path);

  restore.sort();
  del.sort();
  return { restore, delete: del };
}

/** Same text the Zed extension shows: paths aligned at column 11. */
export function formatDiff(diff: SnapshotDiff): string {
  return [
    ...diff.restore.map((path) => `  restore  ${path}`),
    ...diff.delete.map((path) => `  delete   ${path}`),
  ].join("\n");
}

// --- metadata ------------------------------------------------------------

function asStringOrNull(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function asNumberOrNull(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function parseEntry(raw: unknown): MetadataEntry | null {
  if (!raw || typeof raw !== "object") return null;
  const record = raw as Record<string, unknown>;
  const ref = record.ref;
  if (typeof ref !== "string" || parseRefId(ref) === null) return null;
  const kind = record.kind;
  const resolvedKind: SnapshotKind =
    kind === "turn" || kind === "safety" || kind === "manual" ? kind : "manual";
  return {
    ref,
    kind: resolvedKind,
    sessionId: asStringOrNull(record.sessionId),
    entryId: asStringOrNull(record.entryId),
    turnIndex: asNumberOrNull(record.turnIndex),
    timestamp: asNumberOrNull(record.timestamp) ?? 0,
    scope: typeof record.scope === "string" ? record.scope : "",
    preview: typeof record.preview === "string" ? record.preview : "",
  };
}

/** Tolerant metadata reader: bad input means "no metadata", never an error. */
export function parseMetadata(json: string | null | undefined): MetadataEntry[] {
  if (!json) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(json);
  } catch {
    return [];
  }
  if (!parsed || typeof parsed !== "object") return [];
  const doc = parsed as Record<string, unknown>;
  if (typeof doc.version === "number" && doc.version > METADATA_VERSION) return [];
  if (!Array.isArray(doc.entries)) return [];
  const entries: MetadataEntry[] = [];
  for (const raw of doc.entries) {
    const entry = parseEntry(raw);
    if (entry) entries.push(entry);
  }
  return entries;
}

export function pruneMetadata(entries: MetadataEntry[], keep = MAX_METADATA_ENTRIES): MetadataEntry[] {
  return entries.length <= keep ? entries.slice() : entries.slice(entries.length - keep);
}

export function serializeMetadata(entries: MetadataEntry[]): string {
  const doc = { version: METADATA_VERSION, entries: pruneMetadata(entries) };
  return `${JSON.stringify(doc, null, 2)}\n`;
}

/** First line of a message, whitespace collapsed, capped at 60 characters. */
export function makePreview(text: string | null | undefined): string {
  const flat = String(text ?? "").replace(/\s+/g, " ").trim();
  return flat.length <= PREVIEW_MAX_CHARS ? flat : flat.slice(0, PREVIEW_MAX_CHARS).trimEnd();
}

function contentText(content: unknown): string {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  const parts: string[] = [];
  for (const block of content) {
    if (block && typeof block === "object") {
      const record = block as Record<string, unknown>;
      if (record.type === "text" && typeof record.text === "string") parts.push(record.text);
    }
  }
  return parts.join(" ");
}

/** Preview text taken from a session entry, when that entry is a user message. */
export function userMessagePreview(entry: unknown): string {
  if (!entry || typeof entry !== "object") return "";
  const message = (entry as Record<string, unknown>).message;
  if (!message || typeof message !== "object") return "";
  const record = message as Record<string, unknown>;
  if (record.role !== "user") return "";
  return makePreview(contentText(record.content));
}

// --- target resolution ---------------------------------------------------

function error(message: string): TargetResolution {
  return { ok: false, error: message };
}

function found(ref: string, entry: MetadataEntry | null): TargetResolution {
  return { ok: true, target: { ref, id: parseRefId(ref) as number, entry } };
}

/**
 * Resolve user input into a snapshot.
 *
 * ""        -> newest `kind: "turn"` entry (falling back to the newest ref)
 * "2"       -> 2nd newest `kind: "turn"` entry (1 = newest)
 * "#0004"   -> explicit snapshot id, any kind
 */
export function resolveTarget(args: string, entries: MetadataEntry[], refs: string[]): TargetResolution {
  const available = new Set(refs);
  const byRef = new Map(entries.map((entry) => [entry.ref, entry]));
  const turns = entries.filter((entry) => entry.kind === "turn" && available.has(entry.ref));
  const arg = args.trim();

  if (arg === "") {
    const newestTurn = turns[turns.length - 1];
    if (newestTurn) return found(newestTurn.ref, newestTurn);
    const latest = latestSnapshotId(refs);
    if (latest === null) {
      return error("No snapshots recorded yet, so there is nothing to revert to.");
    }
    const ref = snapshotRef(latest);
    return found(ref, byRef.get(ref) ?? null);
  }

  if (arg.startsWith("#")) {
    const raw = arg.slice(1).trim();
    if (!/^\d+$/.test(raw)) {
      return error(`Expected a snapshot id after #, e.g. #0004 (got "${raw}").`);
    }
    const id = Number(raw);
    const ref = snapshotRef(id);
    if (!available.has(ref)) return error(`Snapshot ${padId(id)} does not exist.`);
    return found(ref, byRef.get(ref) ?? null);
  }

  if (/^\d+$/.test(arg)) {
    const n = Number(arg);
    if (n < 1) {
      return error("Turn numbers start at 1 (1 = most recent turn). Use #<id> for a snapshot id.");
    }
    const entry = turns[turns.length - n];
    if (!entry) {
      const recorded = turns.length === 0 ? "none recorded" : `${turns.length} recorded`;
      return error(`Turn ${n} not found (${recorded}). Use /snapshots to list them.`);
    }
    return found(entry.ref, entry);
  }

  return error(
    `Unrecognised argument "${arg}". Usage: /undo-turn [n|#id] (n = n-th newest turn, #id = snapshot id).`,
  );
}

// --- formatting ----------------------------------------------------------

export function formatTimestamp(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "(unknown time)";
  return `${new Date(ms).toISOString().slice(0, 19)}Z`;
}

export function describeTarget(target: ResolvedTarget): string {
  const entry = target.entry;
  const id = `snapshot ${padId(target.id)}`;
  if (!entry) return id;
  if (entry.kind === "turn") {
    const details: string[] = [];
    if (entry.timestamp > 0) details.push(formatTimestamp(entry.timestamp));
    if (entry.preview !== "") details.push(`"${entry.preview}"`);
    return details.length === 0 ? `${id} (turn)` : `${id} (${details.join(" · ")})`;
  }
  if (entry.kind === "safety") return `${id} (safety: ${entry.preview || "before revert"})`;
  return `${id} (manual)`;
}

export function formatSnapshotList(entries: MetadataEntry[], refs: string[]): string {
  const ids = snapshotIds(refs).reverse();
  if (ids.length === 0) {
    return "No snapshots recorded yet. The next turn that changes files will create one.";
  }
  const byRef = new Map(entries.map((entry) => [entry.ref, entry]));
  const lines = ids.map((id) => {
    const ref = snapshotRef(id);
    const entry = byRef.get(ref);
    const label = `#${padId(id)}`;
    if (!entry) return `  ${label}  (no metadata)`;
    const when = formatTimestamp(entry.timestamp);
    const parts = [entry.turnIndex !== null ? `turn ${entry.turnIndex}` : entry.kind];
    if (entry.entryId) parts.push(`entry ${entry.entryId}`);
    if (entry.preview) parts.push(`"${entry.preview}"`);
    return `  ${label}  ${entry.kind.padEnd(6)}  ${when}  ${parts.join(" · ")}`;
  });
  return `Snapshots (${ids.length}):\n${lines.join("\n")}`;
}

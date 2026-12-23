// Pi-side half of zed-pi: snapshot the worktree before each turn that mutates
// files, and revert to a snapshot with /undo-turn. The contract lives in
// docs/snapshot-format.md.

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

import {
  MUTATING_TOOLS,
  describeTarget,
  diffSnapshots,
  formatDiff,
  formatSnapshotList,
  makePreview,
  nextSnapshotId,
  resolveTarget,
  snapshotRef,
  userMessagePreview,
  type MetadataEntry,
  type SnapshotKind,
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
  writeMetadata,
  type Exec,
  type Repo,
} from "../lib/git.ts";

interface PendingTurn {
  entryId: string | null;
  turnIndex: number | null;
  timestamp: number;
  preview: string;
}

interface SessionLike {
  getSessionId?: () => string | null;
  getLeafId?: () => string | null;
  getLeafEntry?: () => unknown;
}

interface HandlerContext {
  cwd: string;
  ui: {
    notify(message: string, level?: string): void;
    confirm(title: string, message: string): Promise<boolean>;
  };
  sessionManager?: SessionLike;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export default function zedPiSnapshots(pi: ExtensionAPI): void {
  const exec: Exec = (command, args, options) => pi.exec(command, args, options);

  let repo: Repo | null = null;
  let repoLoaded = false;
  let pendingTurn: PendingTurn | null = null;
  let snapshotTaken = false;
  let lastError: string | null = null;

  const snapshotsDisabled = () => pi.getFlag("no-pi-snapshots") === true;

  async function ensureRepo(cwd: string): Promise<Repo | null> {
    if (!repoLoaded) {
      repo = await discoverRepo(exec, cwd);
      repoLoaded = true;
    }
    return repo;
  }

  function resetSession(): void {
    repo = null;
    repoLoaded = false;
    pendingTurn = null;
    snapshotTaken = false;
    lastError = null;
  }

  async function appendMetadata(current: Repo, entry: MetadataEntry): Promise<void> {
    const entries = await readMetadata(exec, current);
    entries.push(entry);
    await writeMetadata(exec, current, entries);
  }

  async function runUndoTurn(args: string, ctx: HandlerContext): Promise<void> {
    const current = await ensureRepo(ctx.cwd);
    if (!current) {
      ctx.ui.notify("zed-pi: not inside a git repository; nothing to revert.", "warning");
      return;
    }

    const refs = await listSnapshotRefs(exec, current);
    const entries = await readMetadata(exec, current);
    const resolution = resolveTarget(args ?? "", entries, refs);
    if (!resolution.ok) {
      ctx.ui.notify(`zed-pi: ${resolution.error}`, "error");
      return;
    }

    const target = resolution.target;
    const label = describeTarget(target);
    const tree = await resolveTree(exec, current, target.ref);
    const snapshot = await snapshotEntries(exec, current, target.ref);
    const worktree = await worktreeEntries(exec, current);
    const diff = diffSnapshots(snapshot, worktree, current.scope);

    if (diff.restore.length === 0 && diff.delete.length === 0) {
      ctx.ui.notify(`Nothing to revert: the worktree matches ${label}.`, "info");
      return;
    }

    const approved = await ctx.ui.confirm(
      `Revert to ${label}?`,
      `This restores the worktree to ${label}:\n\n${formatDiff(diff)}\n\n` +
        "A safety snapshot of the current files is taken first, so this revert can itself be undone with /undo-turn #<id>.",
    );
    if (!approved) {
      ctx.ui.notify("zed-pi: cancelled, nothing was changed.", "info");
      return;
    }

    const safetyTree = await snapshotWorktree(exec, current);
    const safetyId = nextSnapshotId(await listSnapshotRefs(exec, current));
    const safetyRef = snapshotRef(safetyId);
    await updateRef(exec, current, safetyRef, safetyTree);
    await appendMetadata(current, {
      ref: safetyRef,
      kind: "safety",
      sessionId: null,
      entryId: null,
      turnIndex: null,
      timestamp: Date.now(),
      scope: current.scope,
      preview: makePreview(`before revert of ${target.ref}`),
    });

    await applyDiff(exec, current, tree, diff);

    const safetyLabel = String(safetyId).padStart(4, "0");
    ctx.ui.notify(
      `zed-pi: reverted the worktree to ${label} (${diff.restore.length} restored, ${diff.delete.length} deleted).\n` +
        `Safety snapshot: ${safetyRef} (undo with /undo-turn #${safetyLabel}).`,
      "info",
    );
  }

  pi.registerFlag("no-pi-snapshots", {
    description: "Disable zed-pi per-turn worktree snapshots",
    type: "boolean",
    default: false,
  });

  pi.on("session_start", async () => {
    resetSession();
  });

  pi.on("turn_start", async (event, ctx) => {
    if (snapshotsDisabled()) {
      pendingTurn = null;
      return;
    }
    const session = (ctx as unknown as HandlerContext).sessionManager;
    pendingTurn = {
      entryId: session?.getLeafId?.() ?? null,
      turnIndex: typeof event.turnIndex === "number" ? event.turnIndex : null,
      timestamp: typeof event.timestamp === "number" ? event.timestamp : Date.now(),
      preview: userMessagePreview(session?.getLeafEntry?.()),
    };
    snapshotTaken = false;
  });

  pi.on("tool_call", async (event, ctx) => {
    if (snapshotTaken || pendingTurn === null || snapshotsDisabled()) return;
    if (!MUTATING_TOOLS.has(String(event.toolName ?? ""))) return;

    // Set before awaiting so parallel tool calls in one turn cannot double-snapshot.
    snapshotTaken = true;
    const turn = pendingTurn;

    try {
      const current = await ensureRepo(ctx.cwd);
      if (!current) return;

      const tree = await snapshotWorktree(exec, current);
      const refs = await listSnapshotRefs(exec, current);
      const ref = snapshotRef(nextSnapshotId(refs));
      await updateRef(exec, current, ref, tree);

      const session = (ctx as unknown as HandlerContext).sessionManager;
      const kind: SnapshotKind = "turn";
      await appendMetadata(current, {
        ref,
        kind,
        sessionId: session?.getSessionId?.() ?? null,
        entryId: turn.entryId,
        turnIndex: turn.turnIndex,
        timestamp: turn.timestamp,
        scope: current.scope,
        preview: turn.preview,
      });
    } catch (error) {
      // Never break the user's turn because a snapshot failed.
      lastError = errorMessage(error);
    }
  });

  pi.on("turn_end", async () => {
    pendingTurn = null;
    snapshotTaken = false;
  });

  pi.registerCommand("snapshots", {
    description: "List zed-pi worktree snapshots",
    handler: async (_args, ctx) => {
      try {
        const current = await ensureRepo(ctx.cwd);
        if (!current) {
          ctx.ui.notify("zed-pi: not inside a git repository; snapshots are off here.", "warning");
          return;
        }
        const refs = await listSnapshotRefs(exec, current);
        const entries = await readMetadata(exec, current);
        const lines = [formatSnapshotList(entries, refs)];
        if (lastError !== null) lines.push("", `Last snapshot error: ${lastError}`);
        ctx.ui.notify(lines.join("\n"), "info");
      } catch (error) {
        ctx.ui.notify(`zed-pi: ${errorMessage(error)}`, "error");
      }
    },
  });

  pi.registerCommand("undo-turn", {
    description:
      "Revert the worktree to a snapshot: /undo-turn [n|#id] (n = n-th newest turn, #id = snapshot id)",
    handler: async (args, ctx) => {
      try {
        await runUndoTurn(args ?? "", ctx as unknown as HandlerContext);
      } catch (error) {
        ctx.ui.notify(`zed-pi: ${errorMessage(error)}`, "error");
      }
    },
  });
}

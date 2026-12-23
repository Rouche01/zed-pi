import { execFile } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { promisify } from "node:util";

import type { Exec } from "../lib/git.ts";

const pExecFile = promisify(execFile);

/** Exec adapter so tests exercise the real git binary instead of pi.exec. */
export const nodeExec: Exec = async (command, args, options) => {
  try {
    const { stdout, stderr } = await pExecFile(command, args, {
      cwd: options?.cwd,
      maxBuffer: 128 * 1024 * 1024,
      encoding: "utf8",
    });
    return { stdout: String(stdout), stderr: String(stderr), code: 0 };
  } catch (error) {
    const e = error as { stdout?: string; stderr?: string; code?: number | string };
    return {
      stdout: String(e.stdout ?? ""),
      stderr: String(e.stderr ?? String(error)),
      code: typeof e.code === "number" ? e.code : 1,
    };
  }
};

export async function git(cwd: string, args: string[]): Promise<string> {
  const result = await nodeExec("git", ["-C", cwd, ...args], { cwd });
  if (result.code !== 0) throw new Error(`git ${args.join(" ")} failed: ${result.stderr}`);
  return result.stdout;
}

export async function makeRepo(prefix = "zed-pi-test-", initArgs: string[] = []): Promise<string> {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  await git(dir, ["init", "-q", ...initArgs]);
  await git(dir, ["config", "user.email", "test@example.com"]);
  await git(dir, ["config", "user.name", "Test"]);
  return dir;
}

export function write(root: string, relPath: string, content: string): void {
  const full = join(root, relPath);
  mkdirSync(dirname(full), { recursive: true });
  writeFileSync(full, content, "utf8");
}

export function read(root: string, relPath: string): string {
  return readFileSync(join(root, relPath), "utf8");
}

export function exists(root: string, relPath: string): boolean {
  return existsSync(join(root, relPath));
}

export async function commitAll(cwd: string, message = "commit"): Promise<void> {
  await git(cwd, ["add", "-A"]);
  await git(cwd, ["-c", "commit.gpgsign=false", "commit", "-qm", message]);
}

export async function status(cwd: string): Promise<string> {
  return git(cwd, ["status", "--porcelain=v1", "-uall"]);
}

export interface FakeCommand {
  description: string;
  handler: (args: string, ctx: unknown) => unknown;
}

export interface FakePiOptions {
  flags?: Record<string, unknown>;
}

export function createFakePi(options: FakePiOptions = {}) {
  const handlers: Record<string, Array<(event: unknown, ctx: unknown) => unknown>> = {};
  const commands: Record<string, FakeCommand> = {};
  const flags: Record<string, unknown> = { ...(options.flags ?? {}) };

  const api = {
    on(event: string, handler: (event: unknown, ctx: unknown) => unknown) {
      (handlers[event] ??= []).push(handler);
    },
    registerCommand(name: string, command: FakeCommand) {
      commands[name] = command;
    },
    registerFlag(name: string, flag: { default?: unknown }) {
      if (!(name in flags)) flags[name] = flag.default;
    },
    getFlag(name: string) {
      return flags[name];
    },
    exec: nodeExec,
  };

  async function emit(event: string, payload: unknown, ctx: unknown): Promise<void> {
    for (const handler of handlers[event] ?? []) await handler(payload, ctx);
  }

  async function runCommand(name: string, args: string, ctx: unknown): Promise<void> {
    const command = commands[name];
    if (!command) throw new Error(`command not registered: ${name}`);
    await command.handler(args, ctx);
  }

  return { api, handlers, commands, flags, emit, runCommand };
}

export interface FakeCtxOptions {
  cwd: string;
  confirm?: boolean;
  sessionId?: string;
  leafId?: string;
  userMessage?: string;
}

export function createFakeCtx(options: FakeCtxOptions) {
  const notifications: Array<{ level: string; message: string }> = [];
  const confirms: Array<{ title: string; message: string }> = [];

  const ctx = {
    cwd: options.cwd,
    hasUI: true,
    mode: "rpc",
    isProjectTrusted: () => true,
    ui: {
      notify(message: string, level = "info"): void {
        notifications.push({ level, message });
      },
      async confirm(title: string, message: string): Promise<boolean> {
        confirms.push({ title, message });
        return options.confirm !== false;
      },
    },
    sessionManager: {
      getSessionId: () => options.sessionId ?? "session-1",
      getLeafId: () => options.leafId ?? "8bb3e7c8",
      getLeafEntry: () => ({
        type: "message",
        id: options.leafId ?? "8bb3e7c8",
        message: { role: "user", content: options.userMessage ?? "fix the revert bug" },
      }),
    },
  };

  return { ctx, notifications, confirms };
}

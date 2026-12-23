mod changes;
mod snapshot;

use changes::{parse_status, plan_revert, scope_changes, PathChange, RevertPlan};
use snapshot::{
    describe_target, diff_snapshots, next_snapshot_id, parse_ls_files, parse_ls_tree,
    parse_metadata, resolve_revert_target, snapshot_labels, snapshot_ref, FileEntry, SnapshotDiff,
    SnapshotMeta, META_REF, SNAPSHOT_REF_PREFIX,
};
use zed_extension_api::{
    process::Command, Extension, SlashCommand, SlashCommandArgumentCompletion, SlashCommandOutput,
    Worktree,
};

/// The only argument `/pi-revert` and `/pi-revert-all` act on. Anything else
/// is a preview.
const CONFIRM_ARG: &str = "confirm";

struct ZedPi;

impl Extension for ZedPi {
    fn new() -> Self {
        Self
    }

    fn complete_slash_command_argument(
        &self,
        command: SlashCommand,
        _args: Vec<String>,
    ) -> Result<Vec<SlashCommandArgumentCompletion>, String> {
        let completions = match command.name.as_str() {
            "pi-revert" | "pi-revert-all" => vec![SlashCommandArgumentCompletion {
                label: CONFIRM_ARG.to_string(),
                new_text: CONFIRM_ARG.to_string(),
                run_command: true,
            }],
            _ => Vec::new(),
        };
        Ok(completions)
    }

    fn run_slash_command(
        &self,
        command: SlashCommand,
        args: Vec<String>,
        worktree: Option<&Worktree>,
    ) -> Result<SlashCommandOutput, String> {
        match command.name.as_str() {
            "pi-context" => run_pi_context(worktree),
            "pi-mark" => run_pi_mark(worktree),
            "pi-revert" => run_pi_revert(&args, worktree),
            "pi-revert-all" => run_pi_revert_all(&args, worktree),
            _ => Err(format!("Unknown slash command: {}", command.name)),
        }
    }
}

fn text_output(text: impl Into<String>) -> SlashCommandOutput {
    SlashCommandOutput {
        sections: vec![],
        text: text.into(),
    }
}

fn run_pi_context(worktree: Option<&Worktree>) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-context requires an open worktree")?;

    const CONTEXT_PATHS: &[&str] = &[
        ".pi/prompts/zed-pi.md",
        ".pi/prompts/context.md",
        ".pi/zed-pi-context.md",
    ];

    for path in CONTEXT_PATHS {
        if let Ok(text) = worktree.read_text_file(path) {
            if !text.trim().is_empty() {
                return Ok(text_output(format!("Project context for Pi:\n\n{text}")));
            }
        }
    }

    Err(format!(
        "No Pi context file found. Create one of: {}",
        CONTEXT_PATHS.join(", ")
    ))
}

/// Result of a git invocation: exit status and captured output.
struct GitOutput {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Runs `git` for the snapshot engine. Production uses the Zed WASM process
/// API; tests inject the host `std::process::Command` so the real recipes can
/// run against scratch repositories.
trait GitExecutor {
    fn run(&self, root: &str, envs: &[(&str, &str)], args: &[&str]) -> Result<GitOutput, String>;
}

/// Production executor backed by `zed_extension_api::process::Command`.
struct WasmGitExecutor;

impl GitExecutor for WasmGitExecutor {
    fn run(&self, root: &str, envs: &[(&str, &str)], args: &[&str]) -> Result<GitOutput, String> {
        let mut command = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args.iter().copied());
        for (key, value) in envs {
            command = command.env(*key, *value);
        }

        let output = command
            .output()
            .map_err(|error| format!("Failed to run `git {}`: {error}", args.join(" ")))?;

        Ok(GitOutput {
            success: output.status == Some(0),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// Host executor used by fixture tests to run the real recipes on scratch repos.
#[cfg(test)]
struct LocalGitExecutor;

#[cfg(test)]
impl GitExecutor for LocalGitExecutor {
    fn run(&self, root: &str, envs: &[(&str, &str)], args: &[&str]) -> Result<GitOutput, String> {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(root).args(args);
        for (key, value) in envs {
            command.env(key, value);
        }

        let output = command
            .output()
            .map_err(|error| format!("Failed to run `git {}`: {error}", args.join(" ")))?;

        Ok(GitOutput {
            success: output.status.success(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// Run `git -C <root> <args>` with optional extra environment, returning stdout.
fn git_env(
    executor: &dyn GitExecutor,
    root: &str,
    envs: &[(&str, &str)],
    args: &[&str],
) -> Result<Vec<u8>, String> {
    let output = executor.run(root, envs, args)?;
    if !output.success {
        return Err(format!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

/// Run `git -C <root> <args>`, returning stdout on success.
fn git(executor: &dyn GitExecutor, root: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    git_env(executor, root, &[], args)
}

/// Run `git -C <root> <args>`, returning `None` when the command fails.
fn git_optional(
    executor: &dyn GitExecutor,
    root: &str,
    args: &[&str],
) -> Result<Option<Vec<u8>>, String> {
    let output = executor.run(root, &[], args)?;
    Ok(if output.success {
        Some(output.stdout)
    } else {
        None
    })
}

fn git_line(executor: &dyn GitExecutor, root: &str, args: &[&str]) -> Result<String, String> {
    let stdout = git(executor, root, args)?;
    Ok(String::from_utf8_lossy(&stdout)
        .trim_end_matches(['\n', '\r'])
        .to_string())
}

/// Where git has to run, and which part of the repository the worktree covers.
struct Repo {
    /// Repository top level, where every git command is run so that the
    /// root-relative paths reported by `git status` remain valid pathspecs.
    toplevel: String,
    /// Repository-root-relative prefix of the open worktree, e.g.
    /// `"packages/app/"`; empty when the worktree is the repository root.
    scope: String,
    /// Absolute path of the git directory, used to hold the throwaway index
    /// that snapshots are built with.
    git_dir: String,
}

fn discover_repo(executor: &dyn GitExecutor, root: &str) -> Result<Repo, String> {
    let toplevel = git_line(executor, root, &["rev-parse", "--show-toplevel"])?;
    let scope = git_line(executor, root, &["rev-parse", "--show-prefix"])?;
    let git_dir = git_line(executor, root, &["rev-parse", "--absolute-git-dir"])?;
    Ok(Repo {
        toplevel,
        scope,
        git_dir,
    })
}

fn describe_scope(repo: &Repo) -> String {
    if repo.scope.is_empty() {
        "the repository root".to_string()
    } else {
        format!("`{}`", repo.scope)
    }
}

/// Every uncommitted change in the worktree: staged, unstaged, and untracked.
fn list_changes(executor: &dyn GitExecutor, repo: &Repo) -> Result<Vec<PathChange>, String> {
    let stdout = git(
        executor,
        &repo.toplevel,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    Ok(scope_changes(parse_status(&stdout), &repo.scope))
}

/// Apply a revert plan: restore tracked paths from `HEAD`, then delete
/// untracked paths.
fn apply_revert_plan(
    executor: &dyn GitExecutor,
    root: &str,
    plan: &RevertPlan,
) -> Result<(), String> {
    if !plan.restore.is_empty() {
        let mut args: Vec<&str> = vec!["restore", "--source=HEAD", "--staged", "--worktree", "--"];
        args.extend(plan.restore.iter().map(String::as_str));
        git(executor, root, &args)?;
    }

    if !plan.clean.is_empty() {
        let mut args: Vec<&str> = vec!["clean", "-f", "-d", "--"];
        args.extend(plan.clean.iter().map(String::as_str));
        git(executor, root, &args)?;
    }

    Ok(())
}

/// Format the enumerated changes the same way for previews and reports.
fn format_changes(changes: &[PathChange]) -> String {
    changes
        .iter()
        .map(PathChange::label)
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_confirmed(args: &[String]) -> bool {
    args.iter().any(|arg| arg.eq_ignore_ascii_case(CONFIRM_ARG))
}

/// Split `/pi-revert` arguments into an optional snapshot target and the
/// confirmation flag, in either order (`0003 confirm`, `confirm 0003`).
fn parse_revert_args(args: &[String]) -> Result<(Option<String>, bool), String> {
    let mut target: Option<String> = None;
    let mut confirmed = false;
    for arg in args {
        if arg.eq_ignore_ascii_case(CONFIRM_ARG) {
            confirmed = true;
        } else if target.is_none() {
            target = Some(arg.clone());
        } else {
            return Err(format!(
                "Unexpected argument `{arg}`. Usage: `/pi-revert [<id>] [confirm]`."
            ));
        }
    }
    Ok((target, confirmed))
}

/// Lines describing every recorded snapshot, newest first.
fn snapshot_list_text(entries: &[SnapshotMeta], refs: &[String]) -> String {
    let labels = snapshot_labels(entries, refs);
    if labels.is_empty() {
        return "No snapshots recorded.".to_string();
    }
    let lines: Vec<String> = labels
        .iter()
        .map(|(_, label)| format!("  {label}"))
        .collect();
    format!(
        "Snapshots ({}), newest first:\n{}",
        labels.len(),
        lines.join("\n")
    )
}

/// Note appended to a preview when the user passed something other than
/// `confirm`, so a typo cannot look like a confirmation that did nothing.
fn unknown_argument_note(args: &[String]) -> String {
    let unknown: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.eq_ignore_ascii_case(CONFIRM_ARG))
        .collect();
    if unknown.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nIgnored unrecognised argument(s): {} (only `{CONFIRM_ARG}` is accepted).",
            unknown.join(" ")
        )
    }
}

/// Throwaway index used to hash the worktree without touching the real index.
fn snapshot_index_path(repo: &Repo) -> String {
    format!("{}/pi-snapshot-index", repo.git_dir)
}

fn git_with_snapshot_index(
    executor: &dyn GitExecutor,
    repo: &Repo,
    args: &[&str],
) -> Result<Vec<u8>, String> {
    let index = snapshot_index_path(repo);
    git_env(
        executor,
        &repo.toplevel,
        &[("GIT_INDEX_FILE", &index)],
        args,
    )
}

fn scope_pathspec(repo: &Repo) -> &str {
    if repo.scope.is_empty() {
        "."
    } else {
        &repo.scope
    }
}

/// Hash the worktree of the open scope into a tree object, leaving the real
/// index untouched, and return the tree id.
fn snapshot_worktree(executor: &dyn GitExecutor, repo: &Repo) -> Result<String, String> {
    git_with_snapshot_index(executor, repo, &["read-tree", "--empty"])?;
    git_with_snapshot_index(executor, repo, &["add", "-A", "--", scope_pathspec(repo)])?;
    let tree = git_with_snapshot_index(executor, repo, &["write-tree"])?;
    Ok(String::from_utf8_lossy(&tree).trim().to_string())
}

/// File entries of a snapshot tree.
fn snapshot_entries(
    executor: &dyn GitExecutor,
    repo: &Repo,
    tree: &str,
) -> Result<Vec<FileEntry>, String> {
    let listing = git(executor, &repo.toplevel, &["ls-tree", "-r", "-z", tree])?;
    Ok(parse_ls_tree(&listing))
}

/// File entries of the current worktree, hashed through the throwaway index so
/// untracked files are included and the real index stays untouched.
fn worktree_entries(executor: &dyn GitExecutor, repo: &Repo) -> Result<Vec<FileEntry>, String> {
    git_with_snapshot_index(executor, repo, &["read-tree", "--empty"])?;
    git_with_snapshot_index(executor, repo, &["add", "-A", "--", scope_pathspec(repo)])?;
    let listing = git_with_snapshot_index(executor, repo, &["ls-files", "-s", "-z"])?;
    Ok(parse_ls_files(&listing))
}

/// Ref names of every recorded snapshot.
fn list_snapshot_refs(executor: &dyn GitExecutor, repo: &Repo) -> Result<Vec<String>, String> {
    let stdout = git(
        executor,
        &repo.toplevel,
        &["for-each-ref", "--format=%(refname)", SNAPSHOT_REF_PREFIX],
    )?;
    Ok(String::from_utf8_lossy(&stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

fn format_diff(diff: &SnapshotDiff) -> String {
    diff.restore
        .iter()
        .map(|path| format!("  restore  {path}"))
        .chain(diff.delete.iter().map(|path| format!("  delete   {path}")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Restore the snapshot content into the worktree and remove files that did
/// not exist at mark time.
///
/// Only the worktree is touched; the index is left as the user left it.
fn apply_snapshot_revert(
    executor: &dyn GitExecutor,
    repo: &Repo,
    tree: &str,
    diff: &SnapshotDiff,
) -> Result<(), String> {
    if !diff.restore.is_empty() {
        let mut args: Vec<&str> = vec!["restore", "--source", tree, "--worktree", "--"];
        args.extend(diff.restore.iter().map(String::as_str));
        git(executor, &repo.toplevel, &args)?;
    }

    if !diff.delete.is_empty() {
        let mut query: Vec<&str> = vec!["ls-files", "-z", "--"];
        query.extend(diff.delete.iter().map(String::as_str));
        let listed = git(executor, &repo.toplevel, &query)?;
        let is_tracked = |path: &str| {
            listed
                .split(|byte| *byte == 0)
                .any(|entry| entry == path.as_bytes())
        };

        let (tracked, untracked): (Vec<&str>, Vec<&str>) = diff
            .delete
            .iter()
            .map(String::as_str)
            .partition(|path| is_tracked(path));

        if !tracked.is_empty() {
            let mut args: Vec<&str> = vec!["rm", "-f", "--"];
            args.extend(tracked);
            git(executor, &repo.toplevel, &args)?;
        }
        if !untracked.is_empty() {
            let mut args: Vec<&str> = vec!["clean", "-f", "-d", "--"];
            args.extend(untracked);
            git(executor, &repo.toplevel, &args)?;
        }
    }

    Ok(())
}

/// Metadata written by the Pi extension, if any; missing is not an error.
fn read_snapshot_metadata(
    executor: &dyn GitExecutor,
    repo: &Repo,
) -> Result<Vec<SnapshotMeta>, String> {
    let Some(stdout) = git_optional(executor, &repo.toplevel, &["cat-file", "blob", META_REF])?
    else {
        return Ok(Vec::new());
    };
    Ok(parse_metadata(&String::from_utf8_lossy(&stdout)))
}

/// Id and tree id of a newly marked snapshot.
struct CreatedSnapshot {
    id: u32,
    tree: String,
}

/// Snapshot the current worktree under the next snapshot id.
fn create_snapshot(executor: &dyn GitExecutor, repo: &Repo) -> Result<CreatedSnapshot, String> {
    let tree = snapshot_worktree(executor, repo)?;
    let id = next_snapshot_id(&list_snapshot_refs(executor, repo)?);
    git(
        executor,
        &repo.toplevel,
        &["update-ref", &snapshot_ref(id), &tree],
    )?;
    Ok(CreatedSnapshot { id, tree })
}

/// Snapshot the current worktree under the next id so a revert can be undone.
/// The Zed extension cannot write metadata blobs, so this ref stays unlabelled.
fn create_safety_snapshot(executor: &dyn GitExecutor, repo: &Repo) -> Result<u32, String> {
    Ok(create_snapshot(executor, repo)?.id)
}

/// `/pi-mark`: record the current worktree so the next `/pi-revert` knows where
/// to restore to. Pi cannot be observed directly, so the user (or a prompt) has
/// to run this before letting Pi edit.
fn run_pi_mark(worktree: Option<&Worktree>) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-mark requires an open worktree")?;
    let executor = WasmGitExecutor;
    let repo = discover_repo(&executor, &worktree.root_path())?;
    let created = create_snapshot(&executor, &repo)?;

    let files = snapshot_entries(&executor, &repo, &created.tree)?
        .iter()
        .filter(|entry| !entry.is_gitlink)
        .count();

    Ok(text_output(format!(
        "Marked snapshot {:04}: {files} file(s) recorded under {}.\n\n\
         Let Pi work, then run `/pi-revert` to preview what changed since this mark, \
         and `/pi-revert {CONFIRM_ARG}` to restore it.",
        created.id,
        describe_scope(&repo)
    )))
}

/// `/pi-revert`: restore the worktree to a recorded snapshot.
///
/// Target defaults to the newest Pi turn snapshot; an explicit snapshot id can
/// be given (`/pi-revert 0003`). Nothing is applied without `confirm`, and a
/// safety snapshot of the current worktree is taken before applying.
fn run_pi_revert(
    args: &[String],
    worktree: Option<&Worktree>,
) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-revert requires an open worktree")?;
    let executor = WasmGitExecutor;
    let repo = discover_repo(&executor, &worktree.root_path())?;

    let refs = list_snapshot_refs(&executor, &repo)?;
    let entries = read_snapshot_metadata(&executor, &repo)?;
    let (target_arg, confirmed) = parse_revert_args(args)?;
    let target = resolve_revert_target(target_arg.as_deref(), &entries, &refs)?;
    let label = describe_target(&target);
    let ref_name = snapshot_ref(target.id);

    let tree = git_line(&executor, &repo.toplevel, &["rev-parse", &ref_name])?;
    let snapshot = snapshot_entries(&executor, &repo, &tree)?;
    let current = worktree_entries(&executor, &repo)?;
    let diff = diff_snapshots(&snapshot, &current, &repo.scope);

    if diff.is_empty() {
        return Ok(text_output(format!(
            "Nothing to revert: the worktree matches {label}."
        )));
    }

    let count = diff.path_count();
    let listing = format_diff(&diff);

    if !confirmed {
        return Ok(text_output(format!(
            "Nothing was reverted. This restores the worktree to {label}.\n\n\
             {count} path(s) differ:\n{listing}\n\n\
             Run `/pi-revert {} {CONFIRM_ARG}` to restore them.\n\n{}",
            target.id,
            snapshot_list_text(&entries, &refs)
        )));
    }

    let safety_id = create_safety_snapshot(&executor, &repo)?;
    apply_snapshot_revert(&executor, &repo, &tree, &diff)?;

    Ok(text_output(format!(
        "Reverted the worktree to {label} ({count} path(s)):\n{listing}\n\n\
         Safety snapshot: {} — restore it with `/pi-revert {safety_id} {CONFIRM_ARG}`.",
        snapshot_ref(safety_id)
    )))
}

fn run_pi_revert_all(
    args: &[String],
    worktree: Option<&Worktree>,
) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-revert-all requires an open worktree")?;
    let executor = WasmGitExecutor;
    let repo = discover_repo(&executor, &worktree.root_path())?;

    let changes = list_changes(&executor, &repo)?;
    if changes.is_empty() {
        return Ok(text_output("No uncommitted changes to revert."));
    }

    // Plan before confirming: an unsafe revert (unmerged files) should be
    // reported whether or not the user asked to apply it.
    let plan = plan_revert(&changes)?;
    let count = plan.path_count();
    let listing = format_changes(&changes);

    if !is_confirmed(args) {
        return Ok(text_output(format!(
            "Nothing was reverted. This reverts every uncommitted change in the worktree to HEAD.\n\n\
             {count} path(s) would be reverted:\n{listing}\n\n\
             Run `/pi-revert-all {CONFIRM_ARG}` to apply.{}",
            unknown_argument_note(args)
        )));
    }

    apply_revert_plan(&executor, &repo.toplevel, &plan)?;

    Ok(text_output(format!(
        "Reverted {count} path(s) to HEAD:\n{listing}"
    )))
}

zed_extension_api::register_extension!(ZedPi);

#[cfg(test)]
mod fixture_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn only_the_confirm_argument_confirms_a_revert() {
        assert!(is_confirmed(&args(&["confirm"])));
        assert!(is_confirmed(&args(&["CONFIRM"])));
        assert!(is_confirmed(&args(&["please", "confirm"])));
    }

    #[test]
    fn bare_or_unrelated_arguments_do_not_confirm_a_revert() {
        assert!(!is_confirmed(&args(&[])));
        assert!(!is_confirmed(&args(&["yes"])));
        assert!(!is_confirmed(&args(&["revert"])));
        assert!(!is_confirmed(&args(&["confirmed"])));
    }

    #[test]
    fn unrecognised_arguments_are_called_out_in_a_preview() {
        assert_eq!(unknown_argument_note(&args(&[])), "");
        assert_eq!(unknown_argument_note(&args(&["confirm"])), "");

        let note = unknown_argument_note(&args(&["yes"]));
        assert!(
            note.contains("yes"),
            "note should quote the argument: {note}"
        );
        assert!(
            note.contains("confirm"),
            "note should name the accepted argument: {note}"
        );
    }

    #[test]
    fn a_preview_lists_restores_and_deletions_separately() {
        let diff = SnapshotDiff {
            restore: vec!["src/lib.rs".to_string()],
            delete: vec!["notes/tmp.txt".to_string()],
        };

        let listing = format_diff(&diff);
        assert_eq!(listing, "  restore  src/lib.rs\n  delete   notes/tmp.txt");
    }

    #[test]
    fn revert_arguments_accept_target_and_confirm_in_either_order() {
        assert_eq!(parse_revert_args(&args(&[])), Ok((None, false)));
        assert_eq!(parse_revert_args(&args(&["confirm"])), Ok((None, true)));
        assert_eq!(
            parse_revert_args(&args(&["0003"])),
            Ok((Some("0003".to_string()), false))
        );
        assert_eq!(
            parse_revert_args(&args(&["0003", "confirm"])),
            Ok((Some("0003".to_string()), true))
        );
        assert_eq!(
            parse_revert_args(&args(&["CONFIRM", "#0004"])),
            Ok((Some("#0004".to_string()), true))
        );
    }

    #[test]
    fn revert_arguments_reject_two_targets() {
        let error =
            parse_revert_args(&args(&["0001", "0002"])).expect_err("two targets must be rejected");
        assert!(error.contains("Unexpected argument `0002`"), "{error}");
        assert!(error.contains("Usage"), "{error}");
    }
}

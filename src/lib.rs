mod changes;
mod snapshot;

use changes::{parse_status, plan_revert, scope_changes, PathChange, RevertPlan};
use snapshot::{
    diff_snapshots, latest_snapshot_id, next_snapshot_id, parse_ls_files, parse_ls_tree,
    snapshot_ref, FileEntry, SnapshotDiff, SNAPSHOT_REF_PREFIX,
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

/// Run `git -C <root> <args>` with optional extra environment, returning stdout.
fn git_env(root: &str, envs: &[(&str, &str)], args: &[&str]) -> Result<Vec<u8>, String> {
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

    if output.status != Some(0) {
        return Err(format!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    Ok(output.stdout)
}

/// Run `git -C <root> <args>`, returning stdout on success.
fn git(root: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    git_env(root, &[], args)
}

fn git_line(root: &str, args: &[&str]) -> Result<String, String> {
    let stdout = git(root, args)?;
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

fn discover_repo(root: &str) -> Result<Repo, String> {
    let toplevel = git_line(root, &["rev-parse", "--show-toplevel"])?;
    let scope = git_line(root, &["rev-parse", "--show-prefix"])?;
    let git_dir = git_line(root, &["rev-parse", "--absolute-git-dir"])?;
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
fn list_changes(repo: &Repo) -> Result<Vec<PathChange>, String> {
    let stdout = git(
        &repo.toplevel,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    Ok(scope_changes(parse_status(&stdout), &repo.scope))
}

/// Apply a revert plan: restore tracked paths from `HEAD`, then delete
/// untracked paths.
fn apply_revert_plan(root: &str, plan: &RevertPlan) -> Result<(), String> {
    if !plan.restore.is_empty() {
        let mut args: Vec<&str> = vec!["restore", "--source=HEAD", "--staged", "--worktree", "--"];
        args.extend(plan.restore.iter().map(String::as_str));
        git(root, &args)?;
    }

    if !plan.clean.is_empty() {
        let mut args: Vec<&str> = vec!["clean", "-f", "-d", "--"];
        args.extend(plan.clean.iter().map(String::as_str));
        git(root, &args)?;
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

fn git_with_snapshot_index(repo: &Repo, args: &[&str]) -> Result<Vec<u8>, String> {
    let index = snapshot_index_path(repo);
    git_env(&repo.toplevel, &[("GIT_INDEX_FILE", &index)], args)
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
fn snapshot_worktree(repo: &Repo) -> Result<String, String> {
    git_with_snapshot_index(repo, &["read-tree", "--empty"])?;
    git_with_snapshot_index(repo, &["add", "-A", "--", scope_pathspec(repo)])?;
    let tree = git_with_snapshot_index(repo, &["write-tree"])?;
    Ok(String::from_utf8_lossy(&tree).trim().to_string())
}

/// File entries of a snapshot tree.
fn snapshot_entries(repo: &Repo, tree: &str) -> Result<Vec<FileEntry>, String> {
    let listing = git(&repo.toplevel, &["ls-tree", "-r", "-z", tree])?;
    Ok(parse_ls_tree(&listing))
}

/// File entries of the current worktree, hashed through the throwaway index so
/// untracked files are included and the real index stays untouched.
fn worktree_entries(repo: &Repo) -> Result<Vec<FileEntry>, String> {
    git_with_snapshot_index(repo, &["read-tree", "--empty"])?;
    git_with_snapshot_index(repo, &["add", "-A", "--", scope_pathspec(repo)])?;
    let listing = git_with_snapshot_index(repo, &["ls-files", "-s", "-z"])?;
    Ok(parse_ls_files(&listing))
}

/// Ref names of every recorded snapshot.
fn list_snapshot_refs(repo: &Repo) -> Result<Vec<String>, String> {
    let stdout = git(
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
fn apply_snapshot_revert(repo: &Repo, tree: &str, diff: &SnapshotDiff) -> Result<(), String> {
    if !diff.restore.is_empty() {
        let mut args: Vec<&str> = vec!["restore", "--source", tree, "--worktree", "--"];
        args.extend(diff.restore.iter().map(String::as_str));
        git(&repo.toplevel, &args)?;
    }

    if !diff.delete.is_empty() {
        let mut query: Vec<&str> = vec!["ls-files", "-z", "--"];
        query.extend(diff.delete.iter().map(String::as_str));
        let listed = git(&repo.toplevel, &query)?;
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
            git(&repo.toplevel, &args)?;
        }
        if !untracked.is_empty() {
            let mut args: Vec<&str> = vec!["clean", "-f", "-d", "--"];
            args.extend(untracked);
            git(&repo.toplevel, &args)?;
        }
    }

    Ok(())
}

/// `/pi-mark`: record the current worktree so the next `/pi-revert` knows where
/// to restore to. Pi cannot be observed directly, so the user (or a prompt) has
/// to run this before letting Pi edit.
fn run_pi_mark(worktree: Option<&Worktree>) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-mark requires an open worktree")?;
    let repo = discover_repo(&worktree.root_path())?;

    let id = next_snapshot_id(&list_snapshot_refs(&repo)?);
    let tree = snapshot_worktree(&repo)?;
    let ref_name = snapshot_ref(id);
    git(&repo.toplevel, &["update-ref", &ref_name, &tree])?;

    let files = snapshot_entries(&repo, &tree)?
        .iter()
        .filter(|entry| !entry.is_gitlink)
        .count();

    Ok(text_output(format!(
        "Marked snapshot {id:04}: {files} file(s) recorded under {}.\n\n\
         Let Pi work, then run `/pi-revert` to preview what changed since this mark, \
         and `/pi-revert {CONFIRM_ARG}` to restore it.",
        describe_scope(&repo)
    )))
}

/// `/pi-revert`: restore the paths that changed since the last `/pi-mark`.
///
/// Refuses when no snapshot exists rather than falling back to a blanket
/// revert of the worktree.
fn run_pi_revert(
    args: &[String],
    worktree: Option<&Worktree>,
) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-revert requires an open worktree")?;
    let repo = discover_repo(&worktree.root_path())?;

    let Some(id) = latest_snapshot_id(&list_snapshot_refs(&repo)?) else {
        return Err(
            "No Pi snapshot found, so there is nothing to revert to.\n\n\
                    Run `/pi-mark` before Pi starts a turn, then `/pi-revert` afterwards. \
                    To discard every uncommitted change instead, use `/pi-revert-all`."
                .to_string(),
        );
    };

    let tree = git_line(&repo.toplevel, &["rev-parse", &snapshot_ref(id)])?;
    let snapshot = snapshot_entries(&repo, &tree)?;
    let current = worktree_entries(&repo)?;
    let diff = diff_snapshots(&snapshot, &current, &repo.scope);

    if diff.is_empty() {
        return Ok(text_output(format!(
            "Nothing to revert: the worktree matches snapshot {id:04}."
        )));
    }

    let count = diff.path_count();
    let listing = format_diff(&diff);

    if !is_confirmed(args) {
        return Ok(text_output(format!(
            "Nothing was reverted. This restores the worktree to snapshot {id:04}.\n\n\
             {count} path(s) changed since the mark:\n{listing}\n\n\
             Run `/pi-revert {CONFIRM_ARG}` to restore them.{}",
            unknown_argument_note(args)
        )));
    }

    apply_snapshot_revert(&repo, &tree, &diff)?;

    Ok(text_output(format!(
        "Restored snapshot {id:04} ({count} path(s)):\n{listing}"
    )))
}

fn run_pi_revert_all(
    args: &[String],
    worktree: Option<&Worktree>,
) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-revert-all requires an open worktree")?;
    let repo = discover_repo(&worktree.root_path())?;

    let changes = list_changes(&repo)?;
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

    apply_revert_plan(&repo.toplevel, &plan)?;

    Ok(text_output(format!(
        "Reverted {count} path(s) to HEAD:\n{listing}"
    )))
}

zed_extension_api::register_extension!(ZedPi);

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
}

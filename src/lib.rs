mod changes;

use changes::{parse_status, plan_revert, scope_changes, PathChange, RevertPlan};
use zed_extension_api::{
    process::Command, Extension, SlashCommand, SlashCommandArgumentCompletion, SlashCommandOutput,
    Worktree,
};

/// The only argument `/pi-revert-all` acts on. Anything else is a preview.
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
            "pi-revert-all" => vec![SlashCommandArgumentCompletion {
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
            "pi-revert-all" => run_pi_revert_all(&args, worktree),
            "pi-revert" => run_pi_revert(),
            _ => Err(format!("Unknown slash command: {}", command.name)),
        }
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
                return Ok(SlashCommandOutput {
                    sections: vec![],
                    text: format!("Project context for Pi:\n\n{text}"),
                });
            }
        }
    }

    Err(format!(
        "No Pi context file found. Create one of: {}",
        CONTEXT_PATHS.join(", ")
    ))
}

/// Run `git -C <root> <args>`, returning stdout on success.
fn git(root: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args.iter().copied())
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
}

fn discover_repo(root: &str) -> Result<Repo, String> {
    let toplevel = git_line(root, &["rev-parse", "--show-toplevel"])?;
    let scope = git_line(root, &["rev-parse", "--show-prefix"])?;
    Ok(Repo { toplevel, scope })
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

fn run_pi_revert_all(
    args: &[String],
    worktree: Option<&Worktree>,
) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-revert-all requires an open worktree")?;
    let repo = discover_repo(&worktree.root_path())?;

    let changes = list_changes(&repo)?;
    if changes.is_empty() {
        return Ok(SlashCommandOutput {
            sections: vec![],
            text: "No uncommitted changes to revert.".to_string(),
        });
    }

    // Plan before confirming: an unsafe revert (unmerged files) should be
    // reported whether or not the user asked to apply it.
    let plan = plan_revert(&changes)?;
    let count = plan.path_count();
    let listing = format_changes(&changes);

    if !is_confirmed(args) {
        let mut text = format!(
            "Nothing was reverted. This reverts every uncommitted change in the worktree to HEAD.\n\n\
             {count} path(s) would be reverted:\n{listing}\n\n\
             Run `/pi-revert-all {CONFIRM_ARG}` to apply."
        );
        let unknown: Vec<&str> = args
            .iter()
            .map(String::as_str)
            .filter(|arg| !arg.eq_ignore_ascii_case(CONFIRM_ARG))
            .collect();
        if !unknown.is_empty() {
            text.push_str(&format!(
                "\n\nIgnored unrecognised argument(s): {} (only `{CONFIRM_ARG}` is accepted).",
                unknown.join(" ")
            ));
        }
        return Ok(SlashCommandOutput {
            sections: vec![],
            text,
        });
    }

    apply_revert_plan(&repo.toplevel, &plan)?;

    Ok(SlashCommandOutput {
        sections: vec![],
        text: format!("Reverted {count} path(s) to HEAD:\n{listing}"),
    })
}

fn is_confirmed(args: &[String]) -> bool {
    args.iter().any(|arg| arg.eq_ignore_ascii_case(CONFIRM_ARG))
}

/// `/pi-revert` is reserved for reverting a single Pi turn.
///
/// This extension cannot yet tell which changes belong to the last Pi turn, so
/// it refuses instead of falling back to a blanket revert of the worktree.
fn run_pi_revert() -> Result<SlashCommandOutput, String> {
    Err(format!(
        "`/pi-revert` needs a snapshot of the last Pi turn, and this extension does not record one yet, \
         so it will not guess and touch your work. Use `/pi-revert-all` (preview, then `/pi-revert-all {CONFIRM_ARG}`) \
         to revert every uncommitted change to HEAD."
    ))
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
    fn pi_revert_refuses_rather_than_falling_back_to_a_blanket_revert() {
        let error = run_pi_revert().expect_err("scoped revert is not implemented yet");
        assert!(error.contains("/pi-revert-all"));
    }
}

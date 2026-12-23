mod changes;

use changes::{parse_status, plan_revert, PathChange, RevertPlan};
use zed_extension_api::{process::Command, Extension, SlashCommand, SlashCommandOutput, Worktree};

struct ZedPi;

impl Extension for ZedPi {
    fn new() -> Self {
        Self
    }

    fn run_slash_command(
        &self,
        command: SlashCommand,
        _args: Vec<String>,
        worktree: Option<&Worktree>,
    ) -> Result<SlashCommandOutput, String> {
        match command.name.as_str() {
            "pi-context" => run_pi_context(worktree),
            "pi-revert" => run_pi_revert(worktree),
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

/// Every uncommitted change in `root`: staged, unstaged, and untracked.
fn list_changes(root: &str) -> Result<Vec<PathChange>, String> {
    let stdout = git(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    Ok(parse_status(&stdout))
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

fn run_pi_revert(worktree: Option<&Worktree>) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-revert requires an open worktree")?;
    let root = worktree.root_path();

    let changes = list_changes(&root)?;
    if changes.is_empty() {
        return Ok(SlashCommandOutput {
            sections: vec![],
            text: "No uncommitted changes to revert.".to_string(),
        });
    }

    let plan = plan_revert(&changes)?;
    apply_revert_plan(&root, &plan)?;

    Ok(SlashCommandOutput {
        sections: vec![],
        text: format!(
            "Reverted {} path(s) to HEAD:\n{}",
            plan.path_count(),
            format_changes(&changes)
        ),
    })
}

zed_extension_api::register_extension!(ZedPi);

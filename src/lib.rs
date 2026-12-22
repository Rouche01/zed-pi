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

fn run_pi_revert(worktree: Option<&Worktree>) -> Result<SlashCommandOutput, String> {
    let worktree = worktree.ok_or("/pi-revert requires an open worktree")?;
    let root = worktree.root_path();

    let diff_output = Command::new("git")
        .args(["-C", &root, "diff", "--name-only"])
        .output()
        .map_err(|e| format!("Failed to run git diff: {e}"))?;

    let files: Vec<String> = std::str::from_utf8(&diff_output.stdout)
        .map_err(|e| format!("Invalid git output: {e}"))?
        .lines()
        .filter(|line| !line.is_empty())
        .map(String::from)
        .collect();

    if files.is_empty() {
        return Ok(SlashCommandOutput {
            sections: vec![],
            text: "No uncommitted changes to revert.".to_string(),
        });
    }

    let mut restore = Command::new("git");
    restore = restore
        .arg("-C")
        .arg(&root)
        .arg("restore")
        .arg("--source=HEAD")
        .arg("--worktree")
        .arg("--");
    for file in &files {
        restore = restore.arg(file);
    }

    let restore_output = restore
        .output()
        .map_err(|e| format!("Failed to run git restore: {e}"))?;

    if restore_output.status != Some(0) {
        let stderr = String::from_utf8_lossy(&restore_output.stderr);
        return Err(format!("git restore failed: {stderr}"));
    }

    Ok(SlashCommandOutput {
        sections: vec![],
        text: format!(
            "Reverted {} file(s) to HEAD:\n{}",
            files.len(),
            files.join("\n")
        ),
    })
}

zed_extension_api::register_extension!(ZedPi);

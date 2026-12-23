//! Enumeration and classification of uncommitted working-tree changes.
//!
//! Nothing in this module touches the filesystem or spawns processes: it turns
//! `git status` porcelain output into typed changes and decides which git
//! operations would bring the worktree back to `HEAD`. The git invocations
//! themselves live in `lib.rs`, so the logic here is cheap to unit-test.

/// One entry of `git status --porcelain=v1 -z --untracked-files=all`.
///
/// `-z` is used on purpose: paths are NUL-terminated and never quoted, so
/// spaces, quotes and non-ASCII bytes cannot be misparsed the way they can in
/// the line-oriented form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathChange {
    /// Index (staged) status column, e.g. `M`, `A`, `D`, `R`, `?`.
    pub index_status: char,
    /// Worktree status column, e.g. `M`, `D`, `?`.
    pub worktree_status: char,
    /// The path as reported by git, relative to the repository root.
    pub path: String,
    /// The source path of a rename or copy (`R` / `C`), if any.
    pub orig_path: Option<String>,
}

/// A coarse classification of a change, used for reporting and for deciding
/// how a revert has to treat it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Untracked,
    Conflicted,
    Added,
    Deleted,
    Renamed,
    TypeChanged,
    Modified,
}

impl PathChange {
    /// Whether git reports this as an untracked path (`??`).
    pub fn is_untracked(&self) -> bool {
        self.index_status == '?' && self.worktree_status == '?'
    }

    /// Whether both sides of the index are unmerged (`UU`, `AA`, `DD`, ...).
    pub fn is_conflicted(&self) -> bool {
        matches!(
            (self.index_status, self.worktree_status),
            ('D', 'D')
                | ('A', 'U')
                | ('U', 'D')
                | ('U', 'A')
                | ('D', 'U')
                | ('A', 'A')
                | ('U', 'U')
        )
    }

    /// Coarse classification of this change.
    pub fn kind(&self) -> ChangeKind {
        if self.is_untracked() {
            return ChangeKind::Untracked;
        }
        if self.is_conflicted() {
            return ChangeKind::Conflicted;
        }
        if self.orig_path.is_some()
            || matches!(self.index_status, 'R' | 'C')
            || matches!(self.worktree_status, 'R' | 'C')
        {
            return ChangeKind::Renamed;
        }
        if self.index_status == 'A' || self.worktree_status == 'A' {
            return ChangeKind::Added;
        }
        if self.index_status == 'D' || self.worktree_status == 'D' {
            return ChangeKind::Deleted;
        }
        if self.index_status == 'T' || self.worktree_status == 'T' {
            return ChangeKind::TypeChanged;
        }
        ChangeKind::Modified
    }

    /// Single-line description for the user, e.g. `M  src/lib.rs` or
    /// `R  new.rs <- old.rs`.
    pub fn label(&self) -> String {
        let mut label = format!(
            "{}{} {}",
            self.index_status, self.worktree_status, self.path
        );
        if let Some(orig) = &self.orig_path {
            label.push_str(&format!(" <- {orig}"));
        }
        label
    }
}

/// What a revert has to do for a single change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevertAction {
    /// `git restore --source=HEAD --staged --worktree` on the path (plus the
    /// original path for renames). Covers modified, deleted, type-changed,
    /// staged-new and renamed entries.
    Restore,
    /// `git clean -f -d` on an untracked path.
    Clean,
}

/// The concrete git operations needed to bring the worktree back to `HEAD`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RevertPlan {
    /// Paths for `git restore --source=HEAD --staged --worktree --`.
    pub restore: Vec<String>,
    /// Paths for `git clean -f -d --`.
    pub clean: Vec<String>,
}

impl RevertPlan {
    /// Total number of distinct paths the plan acts on.
    pub fn path_count(&self) -> usize {
        self.restore.len() + self.clean.len()
    }
}

/// Parse the NUL-separated output of
/// `git status --porcelain=v1 -z --untracked-files=all`.
///
/// Malformed entries are skipped rather than trusted; a rename or copy entry is
/// followed by one extra NUL-terminated field holding the original path.
pub fn parse_status(stdout: &[u8]) -> Vec<PathChange> {
    let mut changes = Vec::new();
    let mut fields = stdout.split(|byte| *byte == 0);

    while let Some(entry) = fields.next() {
        if entry.is_empty() {
            continue;
        }
        // "XY path": two status columns, a space, then the path.
        if entry.len() < 4 || entry[2] != b' ' {
            continue;
        }

        let index_status = entry[0] as char;
        let worktree_status = entry[1] as char;
        if index_status == '!' {
            // Ignored files are never requested, but never revert them if they
            // somehow show up.
            continue;
        }

        let path = String::from_utf8_lossy(&entry[3..]).into_owned();
        let orig_path = if matches!(index_status, 'R' | 'C') || matches!(worktree_status, 'R' | 'C')
        {
            fields
                .next()
                .map(|orig| String::from_utf8_lossy(orig).into_owned())
        } else {
            None
        };

        changes.push(PathChange {
            index_status,
            worktree_status,
            path,
            orig_path,
        });
    }

    changes
}

/// Whether reverting these changes can be done without destroying merge state.
///
/// A file with conflict markers lives in no commit, so restoring it from
/// `HEAD` would silently discard the conflict resolution. Refusing beats
/// guessing.
pub fn is_safe_to_revert(changes: &[PathChange]) -> bool {
    !changes.iter().any(PathChange::is_conflicted)
}

/// Decide which git operations revert `changes` back to `HEAD`.
///
/// Fails when a revert would be unsafe (unresolved merge conflicts), naming the
/// offending paths so the user can finish or abort the merge first.
pub fn plan_revert(changes: &[PathChange]) -> Result<RevertPlan, String> {
    if !is_safe_to_revert(changes) {
        let conflicted: Vec<String> = changes
            .iter()
            .filter(|change| change.is_conflicted())
            .map(PathChange::label)
            .collect();
        return Err(format!(
            "Refusing to revert while files are unmerged. Resolve or abort the merge first:\n{}",
            conflicted.join("\n")
        ));
    }

    let mut plan = RevertPlan::default();
    for change in changes {
        match revert_action(change) {
            RevertAction::Clean => push_unique(&mut plan.clean, &change.path),
            RevertAction::Restore => {
                push_unique(&mut plan.restore, &change.path);
                if let Some(orig) = &change.orig_path {
                    push_unique(&mut plan.restore, orig);
                }
            }
        }
    }
    Ok(plan)
}

/// Keep only the changes that fall inside `scope`, a repository-root-relative
/// directory prefix such as `"packages/app/"` (empty at the repository root).
///
/// A rename is kept when either side of it is inside the scope, because
/// undoing it has to touch both paths.
pub fn scope_changes(changes: Vec<PathChange>, scope: &str) -> Vec<PathChange> {
    if scope.is_empty() {
        return changes;
    }
    changes
        .into_iter()
        .filter(|change| {
            change.path.starts_with(scope)
                || change
                    .orig_path
                    .as_deref()
                    .is_some_and(|orig| orig.starts_with(scope))
        })
        .collect()
}

/// The action a revert performs for `change`.
pub fn revert_action(change: &PathChange) -> RevertAction {
    match change.kind() {
        ChangeKind::Untracked => RevertAction::Clean,
        _ => RevertAction::Restore,
    }
}

fn push_unique(paths: &mut Vec<String>, path: &str) {
    if !paths.iter().any(|existing| existing == path) {
        paths.push(path.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn porcelain(entries: &[&str]) -> Vec<PathChange> {
        let mut raw = Vec::new();
        for entry in entries {
            raw.extend_from_slice(entry.as_bytes());
            raw.push(0);
        }
        parse_status(&raw)
    }

    #[test]
    fn parses_empty_output_as_no_changes() {
        assert_eq!(parse_status(b""), vec![]);
        assert_eq!(parse_status(b"\0\0"), vec![]);
    }

    #[test]
    fn parses_each_status_column_independently() {
        let changes = porcelain(&[
            " D deleted_in_worktree.txt",
            "M  modified_in_index.txt",
            " M modified_in_worktree.txt",
            "MM modified_both.txt",
            "A  added_in_index.txt",
            "AD added_then_deleted.txt",
            " D staged_delete.txt",
        ]);

        assert_eq!(changes.len(), 7);
        assert_eq!(changes[0].path, "deleted_in_worktree.txt");
        assert_eq!(
            (changes[0].index_status, changes[0].worktree_status),
            (' ', 'D')
        );
        assert_eq!(
            (changes[1].index_status, changes[1].worktree_status),
            ('M', ' ')
        );
        assert_eq!(
            (changes[2].index_status, changes[2].worktree_status),
            (' ', 'M')
        );
        assert_eq!(changes[2].kind(), ChangeKind::Modified);
        assert_eq!(changes[3].kind(), ChangeKind::Modified);
        assert_eq!(changes[4].kind(), ChangeKind::Added);
        assert_eq!(changes[5].kind(), ChangeKind::Added);
        assert_eq!(changes[0].kind(), ChangeKind::Deleted);
        assert_eq!(changes[6].kind(), ChangeKind::Deleted);
    }

    #[test]
    fn parses_untracked_files() {
        let changes = porcelain(&["?? untracked.txt", "?? newdir/deep file.txt"]);

        assert_eq!(changes.len(), 2);
        assert!(changes.iter().all(PathChange::is_untracked));
        assert_eq!(changes[1].path, "newdir/deep file.txt");
        assert_eq!(changes[1].kind(), ChangeKind::Untracked);
        assert_eq!(revert_action(&changes[1]), RevertAction::Clean);
    }

    #[test]
    fn keeps_paths_with_spaces_intact() {
        let changes = porcelain(&[" M notes/with space.md", "A  spaced name.txt"]);

        assert_eq!(changes[0].path, "notes/with space.md");
        assert_eq!(changes[1].path, "spaced name.txt");
    }

    #[test]
    fn rename_consumes_the_original_path_field() {
        let changes = porcelain(&["R  new name.txt", "old name.txt", " M touched.txt"]);

        assert_eq!(
            changes.len(),
            2,
            "the original path must not be its own entry"
        );
        assert_eq!(changes[0].path, "new name.txt");
        assert_eq!(changes[0].orig_path.as_deref(), Some("old name.txt"));
        assert_eq!(changes[0].kind(), ChangeKind::Renamed);
        assert_eq!(changes[1].path, "touched.txt");
        assert_eq!(changes[1].orig_path, None);
        assert_eq!(revert_action(&changes[0]), RevertAction::Restore);
    }

    #[test]
    fn recognises_type_changes_and_conflicts() {
        let changes = porcelain(&[
            " T typechange.txt",
            "UU conflict.txt",
            "AA both_added.txt",
            "DD both_deleted.txt",
            "AU added_by_us.txt",
            "UD deleted_by_them.txt",
        ]);

        assert_eq!(changes[0].kind(), ChangeKind::TypeChanged);
        assert!(!changes[0].is_conflicted());
        for change in &changes[1..] {
            assert!(
                change.is_conflicted(),
                "{} should be conflicted",
                change.path
            );
            assert_eq!(change.kind(), ChangeKind::Conflicted);
        }
    }

    #[test]
    fn skips_malformed_entries() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"garbage\0");
        raw.extend_from_slice(b"\0");
        raw.extend_from_slice(b" M ok.txt\0");
        raw.extend_from_slice(b"??");

        let changes = parse_status(&raw);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "ok.txt");
    }

    #[test]
    fn plan_restores_tracked_paths_and_cleans_untracked_ones() {
        let changes = porcelain(&[
            " M modified.txt",
            " D deleted.txt",
            "A  added.txt",
            "?? scratch.log",
        ]);

        let plan = plan_revert(&changes).expect("plan should succeed");
        assert_eq!(
            plan.restore,
            vec!["modified.txt", "deleted.txt", "added.txt"]
        );
        assert_eq!(plan.clean, vec!["scratch.log"]);
        assert_eq!(plan.path_count(), 4);
    }

    #[test]
    fn plan_restores_both_sides_of_a_rename() {
        let changes = porcelain(&["R  renamed_new.txt", "renamed_old.txt"]);

        let plan = plan_revert(&changes).expect("plan should succeed");
        assert_eq!(plan.restore, vec!["renamed_new.txt", "renamed_old.txt"]);
        assert!(plan.clean.is_empty());
    }

    #[test]
    fn plan_deduplicates_paths() {
        let changes = porcelain(&[
            // A path that is both the target of one entry and the source of
            // another must only be passed to git once.
            "R  b.txt", "a.txt", " M a.txt",
        ]);

        let plan = plan_revert(&changes).expect("plan should succeed");
        assert_eq!(plan.restore, vec!["b.txt", "a.txt"]);
    }

    #[test]
    fn plan_is_empty_for_clean_worktree() {
        let plan = plan_revert(&[]).expect("plan should succeed");
        assert_eq!(plan, RevertPlan::default());
        assert_eq!(plan.path_count(), 0);
    }

    #[test]
    fn refuses_to_plan_a_revert_during_a_merge_conflict() {
        let changes = porcelain(&[" M fine.txt", "UU conflict.txt"]);
        assert!(!is_safe_to_revert(&changes));

        let error = plan_revert(&changes).expect_err("conflicts must be refused");
        assert!(
            error.contains("conflict.txt"),
            "error should name the path: {error}"
        );
        assert!(
            error.contains("unmerged"),
            "error should explain why: {error}"
        );
    }

    #[test]
    fn labels_are_human_readable() {
        let changes = porcelain(&[" M src/lib.rs", "R  new.rs", "old.rs", "?? tmp/x"]);

        assert_eq!(changes[0].label(), " M src/lib.rs");
        assert_eq!(changes[1].label(), "R  new.rs <- old.rs");
        assert_eq!(changes[2].label(), "?? tmp/x");
    }

    #[test]
    fn scoping_keeps_only_changes_inside_the_worktree() {
        let changes = porcelain(&[
            " M packages/app/main.rs",
            " M packages/other/lib.rs",
            "?? packages/app/notes.txt",
            "R  packages/app/new.rs",
            "packages/other/old.rs",
            "A  root_level.txt",
        ]);

        let scoped = scope_changes(changes, "packages/app/");
        let paths: Vec<&str> = scoped.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "packages/app/main.rs",
                "packages/app/notes.txt",
                "packages/app/new.rs",
            ]
        );
        assert_eq!(
            scoped[2].orig_path.as_deref(),
            Some("packages/other/old.rs")
        );
    }

    #[test]
    fn empty_scope_keeps_every_change() {
        let changes = porcelain(&[" M a.txt", "?? b.txt"]);
        assert_eq!(scope_changes(changes, "").len(), 2);
    }

    #[test]
    fn scope_does_not_match_a_sibling_directory_with_the_same_prefix() {
        let changes = porcelain(&[" M packages/app-extra/main.rs"]);
        assert!(scope_changes(changes, "packages/app/").is_empty());
    }
}

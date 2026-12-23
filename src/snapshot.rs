//! Turn-scoped snapshots stored as git trees under `refs/pi/snapshots/*`.
//!
//! The extension has no clock and cannot write files (only `git` may be
//! executed, without stdin), so a snapshot is a git tree object holding the
//! worktree content at mark time, kept alive by a numbered ref. Reverting a
//! turn compares the current worktree against that tree instead of against
//! `HEAD`, so it works even after `HEAD` has moved.
//!
//! Everything here is pure: git invocations live in `lib.rs`.

/// Namespace holding one ref per snapshot.
pub const SNAPSHOT_REF_PREFIX: &str = "refs/pi/snapshots/";

/// One blob entry of a snapshot tree or of the current worktree listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub oid: String,
    /// Gitlinks (submodules) are listed by git but never compared or restored:
    /// their "content" is a commit in another repository.
    pub is_gitlink: bool,
}

/// What has to happen to bring the worktree back to a snapshot.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SnapshotDiff {
    /// Paths whose content (or existence) has to come back from the snapshot.
    pub restore: Vec<String>,
    /// Paths that did not exist at mark time and therefore have to be removed.
    pub delete: Vec<String>,
}

impl SnapshotDiff {
    pub fn is_empty(&self) -> bool {
        self.restore.is_empty() && self.delete.is_empty()
    }

    pub fn path_count(&self) -> usize {
        self.restore.len() + self.delete.len()
    }
}

/// Parse `git ls-tree -r -z <tree>` (`<mode> <type> <oid>\t<path>\0`).
pub fn parse_ls_tree(stdout: &[u8]) -> Vec<FileEntry> {
    parse_oid_table(stdout, 2)
}

/// Parse `git ls-files -s -z` (`<mode> <oid> <stage>\t<path>\0`).
pub fn parse_ls_files(stdout: &[u8]) -> Vec<FileEntry> {
    parse_oid_table(stdout, 1)
}

/// Both listings share the shape `<mode> <field> <field>\t<path>`, with the
/// object id at a different column.
fn parse_oid_table(stdout: &[u8], oid_index: usize) -> Vec<FileEntry> {
    let mut entries = Vec::new();
    for record in stdout.split(|byte| *byte == 0).filter(|r| !r.is_empty()) {
        let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let meta = String::from_utf8_lossy(&record[..tab]);
        let fields: Vec<&str> = meta.split(' ').collect();
        let (Some(mode), Some(oid)) = (fields.first(), fields.get(oid_index)) else {
            continue;
        };
        entries.push(FileEntry {
            path: String::from_utf8_lossy(&record[tab + 1..]).into_owned(),
            oid: (*oid).to_string(),
            is_gitlink: *mode == "160000",
        });
    }
    entries
}

/// Changes between `snapshot` (the marked worktree) and `current` (now),
/// restricted to the directory prefix `scope` (empty for the repository root).
///
/// A path is restored when the snapshot has it and the current content differs
/// or is missing; a path is deleted when it exists now but not in the
/// snapshot. Identical paths are left alone, so files nobody touched — and
/// files the user edited *before* marking — are never rewritten.
pub fn diff_snapshots(snapshot: &[FileEntry], current: &[FileEntry], scope: &str) -> SnapshotDiff {
    let in_scope = |path: &str| scope.is_empty() || path.starts_with(scope);

    let snapshot: Vec<&FileEntry> = snapshot
        .iter()
        .filter(|entry| !entry.is_gitlink && in_scope(&entry.path))
        .collect();
    let current: Vec<&FileEntry> = current
        .iter()
        .filter(|entry| !entry.is_gitlink && in_scope(&entry.path))
        .collect();

    let mut diff = SnapshotDiff::default();

    for entry in &snapshot {
        let now = current
            .iter()
            .find(|candidate| candidate.path == entry.path)
            .map(|candidate| candidate.oid.as_str());
        if now != Some(entry.oid.as_str()) {
            diff.restore.push(entry.path.clone());
        }
    }

    for entry in &current {
        if !snapshot.iter().any(|marked| marked.path == entry.path) {
            diff.delete.push(entry.path.clone());
        }
    }

    diff.restore.sort();
    diff.delete.sort();
    diff
}

/// Next free snapshot id, given the existing ref names.
pub fn next_snapshot_id(existing_refs: &[String]) -> u32 {
    latest_snapshot_id(existing_refs).map_or(1, |latest| latest + 1)
}

/// Highest snapshot id among `existing_refs`, if any snapshot exists.
pub fn latest_snapshot_id(existing_refs: &[String]) -> Option<u32> {
    existing_refs
        .iter()
        .filter_map(|name| name.strip_prefix(SNAPSHOT_REF_PREFIX))
        .filter_map(|id| id.parse::<u32>().ok())
        .max()
}

/// Ref name for snapshot `id`, zero-padded so it sorts lexicographically.
pub fn snapshot_ref(id: u32) -> String {
    format!("{SNAPSHOT_REF_PREFIX}{id:04}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nul_join(records: &[&str]) -> Vec<u8> {
        let mut raw = Vec::new();
        for record in records {
            raw.extend_from_slice(record.as_bytes());
            raw.push(0);
        }
        raw
    }

    fn entry(path: &str, oid: &str) -> FileEntry {
        FileEntry {
            path: path.to_string(),
            oid: oid.to_string(),
            is_gitlink: false,
        }
    }

    #[test]
    fn parses_a_tree_listing() {
        let entries = parse_ls_tree(&nul_join(&[
            "100644 blob aaa\tone.txt",
            "100644 blob bbb\tdir/two words.txt",
        ]));

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], entry("one.txt", "aaa"));
        assert_eq!(entries[1], entry("dir/two words.txt", "bbb"));
        assert!(!entries[0].is_gitlink);
    }

    #[test]
    fn parses_an_index_listing_with_the_oid_in_the_second_column() {
        let entries = parse_ls_files(&nul_join(&["100644 ccc 0\tone.txt"]));

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0], entry("one.txt", "ccc"));
    }

    #[test]
    fn marks_gitlinks_without_mistaking_them_for_blobs() {
        let entries = parse_ls_tree(&nul_join(&[
            "160000 commit ddd\tvendor/submodule",
            "100644 blob aaa\tkeep.txt",
        ]));

        assert!(entries[0].is_gitlink);
        assert_eq!(entries[0].oid, "ddd");
        assert!(!entries[1].is_gitlink);
    }

    #[test]
    fn skips_malformed_listing_records() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"no-tab-here\0");
        raw.extend_from_slice(b"\0");
        raw.extend_from_slice(b"100644 blob aaa\tgood.txt\0");

        let entries = parse_ls_tree(&raw);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "good.txt");
    }

    #[test]
    fn an_unchanged_worktree_has_nothing_to_revert() {
        let snapshot = vec![entry("a.txt", "1"), entry("b.txt", "2")];
        let current = vec![entry("a.txt", "1"), entry("b.txt", "2")];

        assert!(diff_snapshots(&snapshot, &current, "").is_empty());
    }

    #[test]
    fn restores_modified_and_deleted_paths_and_deletes_created_ones() {
        let snapshot = vec![
            entry("modified.txt", "old-mod"),
            entry("deleted.txt", "old-del"),
            entry("kept.txt", "same"),
        ];
        let current = vec![
            entry("modified.txt", "new-mod"),
            entry("kept.txt", "same"),
            entry("created.txt", "new-file"),
        ];

        let diff = diff_snapshots(&snapshot, &current, "");

        assert_eq!(diff.restore, vec!["deleted.txt", "modified.txt"]);
        assert_eq!(diff.delete, vec!["created.txt"]);
        assert_eq!(diff.path_count(), 3);
    }

    #[test]
    fn a_path_marked_untracked_with_a_new_content_is_restored_not_deleted() {
        let snapshot = vec![entry("scratch.txt", "pre-turn")];
        let current = vec![entry("scratch.txt", "post-turn")];

        let diff = diff_snapshots(&snapshot, &current, "");

        assert_eq!(diff.restore, vec!["scratch.txt"]);
        assert!(diff.delete.is_empty());
    }

    #[test]
    fn diffing_respects_the_worktree_scope() {
        let snapshot = vec![
            entry("packages/app/a.txt", "1"),
            entry("packages/other/b.txt", "2"),
        ];
        let current = vec![
            entry("packages/app/a.txt", "changed"),
            entry("packages/other/b.txt", "changed"),
            entry("packages/app/new.txt", "3"),
            entry("packages/other/new.txt", "4"),
        ];

        let diff = diff_snapshots(&snapshot, &current, "packages/app/");

        assert_eq!(diff.restore, vec!["packages/app/a.txt"]);
        assert_eq!(diff.delete, vec!["packages/app/new.txt"]);
    }

    #[test]
    fn gitlinks_are_ignored_in_both_directions() {
        let gitlink = |path: &str, oid: &str| FileEntry {
            path: path.to_string(),
            oid: oid.to_string(),
            is_gitlink: true,
        };
        let snapshot = vec![gitlink("sub", "old-commit")];
        let current = vec![gitlink("sub", "new-commit"), entry("file.txt", "1")];

        let diff = diff_snapshots(&snapshot, &current, "");

        assert!(diff.restore.is_empty());
        assert_eq!(diff.delete, vec!["file.txt"]);
    }

    #[test]
    fn snapshot_ids_are_sequential_and_gap_free() {
        let refs =
            |names: &[&str]| -> Vec<String> { names.iter().map(|name| name.to_string()).collect() };

        assert_eq!(latest_snapshot_id(&refs(&[])), None);
        assert_eq!(next_snapshot_id(&refs(&[])), 1);

        let existing = refs(&[
            "refs/pi/snapshots/0001",
            "refs/pi/snapshots/0002",
            "refs/pi/snapshots/not-a-number",
            "refs/heads/main",
        ]);
        assert_eq!(latest_snapshot_id(&existing), Some(2));
        assert_eq!(next_snapshot_id(&existing), 3);
    }

    #[test]
    fn snapshot_refs_are_zero_padded() {
        assert_eq!(snapshot_ref(1), "refs/pi/snapshots/0001");
        assert_eq!(snapshot_ref(42), "refs/pi/snapshots/0042");
        assert_eq!(snapshot_ref(12345), "refs/pi/snapshots/12345");
    }
}

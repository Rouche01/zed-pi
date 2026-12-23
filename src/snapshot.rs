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

/// Ref holding the metadata blob written by the Pi extension.
pub const META_REF: &str = "refs/pi/meta";

/// One labelled snapshot read from the metadata blob (`refs/pi/meta`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub ref_name: String,
    /// `"turn"`, `"safety"` or `"manual"`.
    pub kind: String,
    pub entry_id: Option<String>,
    pub turn_index: Option<i64>,
    pub timestamp: i64,
    pub preview: String,
}

/// A resolved revert target: the snapshot id and its metadata, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertTarget {
    pub id: u32,
    pub meta: Option<SnapshotMeta>,
}

fn parse_snapshot_id(ref_name: &str) -> Option<u32> {
    ref_name
        .strip_prefix(SNAPSHOT_REF_PREFIX)?
        .parse::<u32>()
        .ok()
}

/// Tolerant reader for the metadata blob: bad input means "no metadata".
pub fn parse_metadata(json: &str) -> Vec<SnapshotMeta> {
    use zed_extension_api::serde_json;

    let value: serde_json::Value = match serde_json::from_str(json) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    if value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .is_some_and(|version| version > 1)
    {
        return Vec::new();
    }
    let Some(entries) = value.get("entries").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };

    let mut parsed = Vec::new();
    for entry in entries {
        let Some(ref_name) = entry.get("ref").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if parse_snapshot_id(ref_name).is_none() {
            continue;
        }
        let kind = match entry.get("kind").and_then(serde_json::Value::as_str) {
            Some("turn") => "turn",
            Some("safety") => "safety",
            _ => "manual",
        };
        parsed.push(SnapshotMeta {
            ref_name: ref_name.to_string(),
            kind: kind.to_string(),
            entry_id: entry
                .get("entryId")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            turn_index: entry.get("turnIndex").and_then(serde_json::Value::as_i64),
            timestamp: entry
                .get("timestamp")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0),
            preview: entry
                .get("preview")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }
    parsed
}

/// Resolve a user-supplied target (`None` = newest turn snapshot) against the
/// existing snapshot refs and the metadata entries.
///
/// * `None` or empty -> newest `kind: "turn"` entry whose ref exists, falling
///   back to the newest snapshot ref; safety snapshots are never chosen by
///   default.
/// * `"0003"` or `"#0003"` -> that snapshot id, which must exist.
pub fn resolve_revert_target(
    target: Option<&str>,
    entries: &[SnapshotMeta],
    refs: &[String],
) -> Result<RevertTarget, String> {
    let meta_for = |ref_name: &str| -> Option<SnapshotMeta> {
        entries
            .iter()
            .find(|entry| entry.ref_name == ref_name)
            .cloned()
    };

    let arg = target.map(str::trim).filter(|value| !value.is_empty());
    match arg {
        None => {
            let newest_turn = entries
                .iter()
                .rev()
                .find(|entry| {
                    entry.kind == "turn" && refs.iter().any(|name| name == &entry.ref_name)
                })
                .cloned();
            if let Some(meta) = newest_turn {
                let id = parse_snapshot_id(&meta.ref_name).ok_or_else(|| {
                    format!("Invalid snapshot ref in metadata: {}", meta.ref_name)
                })?;
                return Ok(RevertTarget {
                    id,
                    meta: Some(meta),
                });
            }
            let latest = latest_snapshot_id(refs).ok_or_else(|| {
                "No Pi snapshot found, so there is nothing to revert to.\n\n\
                 Run `/pi-mark` before Pi starts a turn, or let a Pi turn edit files so its \
                 snapshot is recorded. To discard every uncommitted change instead, use \
                 `/pi-revert-all`."
                    .to_string()
            })?;
            let meta = meta_for(&snapshot_ref(latest));
            Ok(RevertTarget { id: latest, meta })
        }
        Some(arg) => {
            let digits = arg.strip_prefix('#').unwrap_or(arg);
            if digits.is_empty() || !digits.chars().all(|character| character.is_ascii_digit()) {
                return Err(format!(
                    "`{arg}` is not a snapshot id. Usage: `/pi-revert [<id>] [confirm]`."
                ));
            }
            let id: u32 = digits
                .parse()
                .map_err(|_| format!("`{arg}` is not a snapshot id."))?;
            let ref_name = snapshot_ref(id);
            if !refs.iter().any(|name| name == &ref_name) {
                return Err(format!(
                    "Snapshot {id:04} does not exist. Run `/pi-revert` to preview the newest \
                     snapshot and list the available ones."
                ));
            }
            let meta = meta_for(&ref_name);
            Ok(RevertTarget { id, meta })
        }
    }
}

/// Format epoch milliseconds as `YYYY-MM-DD HH:MM UTC`.
pub fn format_utc(epoch_ms: i64) -> String {
    if epoch_ms <= 0 {
        return "(unknown time)".to_string();
    }
    let seconds = epoch_ms.div_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        (rest % 3600) / 60
    )
}

/// Days since 1970-01-01 to a civil (year, month, day) date in UTC.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

fn describe_meta(id: u32, meta: Option<&SnapshotMeta>) -> String {
    let Some(meta) = meta else {
        return format!("{id:04} · unlabelled");
    };
    let mut parts: Vec<String> = Vec::new();
    match meta.kind.as_str() {
        "turn" => {
            parts.push("turn".to_string());
            if meta.timestamp > 0 {
                parts.push(format_utc(meta.timestamp));
            }
            if let Some(index) = meta.turn_index {
                parts.push(format!("turn #{index}"));
            }
            if !meta.preview.is_empty() {
                parts.push(format!("\"{}\"", meta.preview));
            }
        }
        "safety" => {
            parts.push("safety".to_string());
            if !meta.preview.is_empty() {
                parts.push(format!("\"{}\"", meta.preview));
            }
        }
        _ => parts.push("manual".to_string()),
    }
    format!("{id:04} · {}", parts.join(" · "))
}

/// Label for the target, e.g. `snapshot 0003 · turn · 2026-07-19 12:46 UTC · "fix bug"`.
pub fn describe_target(target: &RevertTarget) -> String {
    format!(
        "snapshot {}",
        describe_meta(target.id, target.meta.as_ref())
    )
}

/// Every existing snapshot as `(id, label)`, newest first, for listing.
pub fn snapshot_labels(entries: &[SnapshotMeta], refs: &[String]) -> Vec<(u32, String)> {
    let mut ids: Vec<u32> = refs
        .iter()
        .filter_map(|name| parse_snapshot_id(name))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter()
        .rev()
        .map(|id| {
            let meta = entries
                .iter()
                .find(|entry| entry.ref_name == snapshot_ref(id));
            (id, describe_meta(id, meta))
        })
        .collect()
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

    fn meta(ref_name: &str, kind: &str) -> SnapshotMeta {
        SnapshotMeta {
            ref_name: ref_name.to_string(),
            kind: kind.to_string(),
            entry_id: Some("8bb3e7c8".to_string()),
            turn_index: Some(0),
            timestamp: 1_798_029_962_737,
            preview: "fix the revert bug".to_string(),
        }
    }

    #[test]
    fn parses_metadata_with_tolerance() {
        assert!(parse_metadata("").is_empty());
        assert!(parse_metadata("not json").is_empty());
        assert!(parse_metadata("{\"version\": 2, \"entries\": []}").is_empty());
        assert!(parse_metadata("{\"version\": 1, \"entries\": 3}").is_empty());

        let entries = parse_metadata(
            r#"{
                "version": 1,
                "entries": [
                    {"ref": "refs/pi/snapshots/0001", "kind": "turn", "entryId": "8bb3e7c8",
                     "turnIndex": 0, "timestamp": 1798029962737, "preview": "fix the revert bug"},
                    {"ref": "refs/pi/snapshots/0002", "kind": "safety", "preview": "before revert"},
                    {"ref": "refs/pi/snapshots/oops", "kind": "turn"},
                    {"kind": "turn"}
                ]
            }"#,
        );

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].kind, "turn");
        assert_eq!(entries[0].turn_index, Some(0));
        assert_eq!(entries[0].preview, "fix the revert bug");
        assert_eq!(entries[1].kind, "safety");
        assert_eq!(entries[1].entry_id, None);
        assert_eq!(entries[1].turn_index, None);
        assert_eq!(entries[1].timestamp, 0);
    }

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(format_utc(1_798_029_962_737), "2026-12-23 12:46 UTC");
        assert_eq!(format_utc(1_000), "1970-01-01 00:00 UTC");
        // Missing timestamps (0) and negative values are reported as unknown.
        assert_eq!(format_utc(0), "(unknown time)");
        assert_eq!(format_utc(-5), "(unknown time)");
        // Leap day.
        assert_eq!(format_utc(1_709_208_000_000), "2024-02-29 12:00 UTC");
    }

    #[test]
    fn default_target_is_the_newest_turn_and_never_a_safety_snapshot() {
        let refs = vec![snapshot_ref(1), snapshot_ref(2), snapshot_ref(3)];
        let entries = vec![
            meta(&snapshot_ref(1), "turn"),
            meta(&snapshot_ref(2), "turn"),
            meta(&snapshot_ref(3), "safety"),
        ];

        let target = resolve_revert_target(None, &entries, &refs).expect("should resolve");
        assert_eq!(target.id, 2);
        assert_eq!(target.meta.as_ref().map(|m| m.kind.as_str()), Some("turn"));
    }

    #[test]
    fn default_target_falls_back_to_the_newest_ref_without_metadata() {
        let refs = vec![snapshot_ref(4), snapshot_ref(9)];
        let target = resolve_revert_target(None, &[], &refs).expect("should resolve");
        assert_eq!(target.id, 9);
        assert!(target.meta.is_none());
    }

    #[test]
    fn explicit_targets_accept_plain_and_hash_ids_including_safety_snapshots() {
        let refs = vec![snapshot_ref(1), snapshot_ref(3)];
        let entries = vec![
            meta(&snapshot_ref(1), "turn"),
            meta(&snapshot_ref(3), "safety"),
        ];

        assert_eq!(
            resolve_revert_target(Some("0001"), &entries, &refs)
                .expect("plain id")
                .id,
            1
        );
        assert_eq!(
            resolve_revert_target(Some("#0003"), &entries, &refs)
                .expect("hash id")
                .id,
            3
        );
    }

    #[test]
    fn rejects_bad_targets_and_missing_snapshots() {
        let refs = vec![snapshot_ref(1)];
        let entries = vec![meta(&snapshot_ref(1), "turn")];

        let missing = resolve_revert_target(Some("0007"), &entries, &refs)
            .expect_err("missing snapshot must fail");
        assert!(
            missing.contains("Snapshot 0007 does not exist"),
            "{missing}"
        );

        let junk =
            resolve_revert_target(Some("latest"), &entries, &refs).expect_err("junk must fail");
        assert!(junk.contains("not a snapshot id"), "{junk}");

        let none = resolve_revert_target(None, &[], &[]).expect_err("no snapshots must fail");
        assert!(none.contains("No Pi snapshot found"), "{none}");
    }

    #[test]
    fn describes_targets_and_lists_snapshots_newest_first() {
        let refs = vec![snapshot_ref(1), snapshot_ref(2), snapshot_ref(3)];
        let entries = vec![
            meta(&snapshot_ref(1), "turn"),
            meta(&snapshot_ref(2), "safety"),
        ];

        let target = resolve_revert_target(Some("0001"), &entries, &refs).expect("target");
        assert_eq!(
            describe_target(&target),
            "snapshot 0001 · turn · 2026-12-23 12:46 UTC · turn #0 · \"fix the revert bug\""
        );

        let labels = snapshot_labels(&entries, &refs);
        assert_eq!(labels.len(), 3);
        assert_eq!(labels[0].0, 3);
        assert_eq!(labels[0].1, "0003 · unlabelled");
        assert_eq!(labels[1].0, 2);
        assert!(labels[1].1.starts_with("0002 · safety"));
        assert_eq!(labels[2].0, 1);
        assert!(labels[2].1.starts_with("0001 · turn"));
    }

    #[test]
    fn manual_targets_have_a_short_label() {
        let refs = vec![snapshot_ref(1)];
        let entries = vec![meta(&snapshot_ref(1), "manual")];
        let target = resolve_revert_target(None, &entries, &refs).expect("target");
        assert_eq!(describe_target(&target), "snapshot 0001 · manual");
    }
}

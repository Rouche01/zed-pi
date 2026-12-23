//! Fixture tests shared with the TypeScript suite (`pi/test/fixtures.test.ts`).
//!
//! Each case in `fixtures/cases.json` is rebuilt as a real scratch git
//! repository, then the production snapshot/diff/apply helpers run against it
//! through `LocalGitExecutor`, which substitutes the host git binary for the
//! Zed WASM process API.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use zed_extension_api::serde_json::{self, Value};

use super::*;

fn load_fixtures() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/cases.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("scratch paths are valid UTF-8")
}

fn string_map(value: &Value) -> Vec<(String, String)> {
    value
        .as_object()
        .expect("fixture field should be an object")
        .iter()
        .map(|(key, item)| {
            (
                key.clone(),
                item.as_str()
                    .expect("fixture map value should be a string")
                    .to_string(),
            )
        })
        .collect()
}

fn string_array(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("fixture field should be an array")
        .iter()
        .map(|item| {
            item.as_str()
                .expect("fixture array item should be a string")
                .to_string()
        })
        .collect()
}

fn optional_string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

struct ScratchRepo {
    path: PathBuf,
}

impl ScratchRepo {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "zed-pi-fixture-{}-{}-{unique}",
            std::process::id(),
            name
        ));
        std::fs::create_dir_all(&path).expect("create scratch repo directory");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn write_file(root: &Path, rel_path: &str, content: &str) {
    let full = root.join(rel_path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("create fixture directory");
    }
    std::fs::write(full, content).expect("write fixture file");
}

fn init_repo(executor: &LocalGitExecutor, root: &Path) {
    let root = path_str(root);
    // Expected blob and tree ids are SHA-1 hashes from the fixture file.
    git(executor, root, &["init", "-q", "--object-format=sha1"]).expect("git init");
    git(
        executor,
        root,
        &["config", "user.email", "test@example.com"],
    )
    .expect("git config email");
    git(executor, root, &["config", "user.name", "Test"]).expect("git config name");
}

fn commit_all(executor: &LocalGitExecutor, root: &Path) {
    let root = path_str(root);
    git(executor, root, &["add", "-A"]).expect("git add initial files");
    git(
        executor,
        root,
        &["-c", "commit.gpgsign=false", "commit", "-qm", "commit"],
    )
    .expect("git commit initial files");
}

fn apply_ops(executor: &LocalGitExecutor, root: &Path, ops: Option<&Value>) {
    let Some(ops) = ops else {
        return;
    };

    if let Some(writes) = ops.get("write").and_then(Value::as_object) {
        for (rel_path, content) in writes {
            write_file(
                root,
                rel_path,
                content.as_str().expect("write content should be a string"),
            );
        }
    }
    if let Some(deletes) = ops.get("delete").and_then(Value::as_array) {
        for path in deletes {
            let rel_path = path.as_str().expect("delete path should be a string");
            std::fs::remove_file(root.join(rel_path)).expect("delete fixture file");
        }
    }
    if let Some(stage) = ops.get("stage").and_then(Value::as_array) {
        for path in stage {
            let rel_path = path.as_str().expect("stage path should be a string");
            git(executor, path_str(root), &["add", "--", rel_path]).expect("git add");
        }
    }
    if let Some(rm) = ops.get("rm").and_then(Value::as_array) {
        for path in rm {
            let rel_path = path.as_str().expect("rm path should be a string");
            git(executor, path_str(root), &["rm", "-q", "--", rel_path]).expect("git rm");
        }
    }
}

fn post_revert_status(executor: &LocalGitExecutor, root: &Path) -> String {
    let stdout = git(
        executor,
        path_str(root),
        &["status", "--porcelain=v1", "-uall"],
    )
    .expect("git status");
    String::from_utf8_lossy(&stdout)
        .trim_end_matches('\n')
        .to_string()
}

fn run_fixture_case(executor: &LocalGitExecutor, case: &Value) {
    let name = case["name"].as_str().expect("case name");
    let scratch = ScratchRepo::new(name);
    let root = scratch.path();

    init_repo(executor, root);
    for (rel_path, content) in string_map(&case["initial"]) {
        write_file(root, &rel_path, &content);
    }
    commit_all(executor, root);
    apply_ops(executor, root, case.get("preMark"));

    let scope = case["scope"].as_str().expect("case scope");
    let workdir = if scope.is_empty() {
        root.to_path_buf()
    } else {
        root.join(scope)
    };
    let repo = discover_repo(executor, path_str(&workdir))
        .unwrap_or_else(|error| panic!("{name}: discover_repo: {error}"));
    assert_eq!(repo.scope, scope, "{name}: discovered scope");

    let expected = &case["expected"];
    let expected_snapshot = &expected["snapshot"];
    let created = create_snapshot(executor, &repo)
        .unwrap_or_else(|error| panic!("{name}: create_snapshot: {error}"));
    assert_eq!(
        u64::from(created.id),
        expected_snapshot["id"].as_u64().expect("snapshot id"),
        "{name}: snapshot id"
    );
    let expected_ref = expected_snapshot["ref"].as_str().expect("snapshot ref");
    assert_eq!(
        snapshot_ref(created.id),
        expected_ref,
        "{name}: snapshot ref"
    );
    assert_eq!(
        created.tree,
        expected_snapshot["tree"].as_str().expect("snapshot tree"),
        "{name}: snapshot tree id"
    );
    assert_eq!(
        git_line(executor, &repo.toplevel, &["rev-parse", expected_ref])
            .expect("resolve snapshot ref"),
        created.tree,
        "{name}: snapshot ref points at the recorded tree"
    );

    let snapshot = snapshot_entries(executor, &repo, &created.tree)
        .unwrap_or_else(|error| panic!("{name}: snapshot_entries: {error}"));
    let actual_entries: BTreeMap<String, String> = snapshot
        .iter()
        .filter(|entry| !entry.is_gitlink)
        .map(|entry| (entry.path.clone(), entry.oid.clone()))
        .collect();
    let expected_entries: BTreeMap<String, String> = string_map(&expected_snapshot["entries"])
        .into_iter()
        .collect();
    assert_eq!(actual_entries, expected_entries, "{name}: snapshot entries");

    apply_ops(executor, root, case.get("postMark"));

    let current = worktree_entries(executor, &repo)
        .unwrap_or_else(|error| panic!("{name}: worktree_entries: {error}"));
    let diff = diff_snapshots(&snapshot, &current, &repo.scope);
    assert_eq!(
        diff.restore,
        string_array(&expected["diff"]["restore"]),
        "{name}: restore list"
    );
    assert_eq!(
        diff.delete,
        string_array(&expected["diff"]["delete"]),
        "{name}: delete list"
    );
    assert_eq!(
        format_diff(&diff),
        expected["preview"].as_str().expect("preview"),
        "{name}: formatted preview text"
    );

    let tree = git_line(executor, &repo.toplevel, &["rev-parse", expected_ref])
        .expect("resolve snapshot ref for revert");
    apply_snapshot_revert(executor, &repo, &tree, &diff)
        .unwrap_or_else(|error| panic!("{name}: apply_snapshot_revert: {error}"));

    for (rel_path, content) in string_map(&expected["files"]) {
        let actual = std::fs::read_to_string(root.join(&rel_path))
            .unwrap_or_else(|error| panic!("{name}: expected `{rel_path}` after revert: {error}"));
        assert_eq!(
            actual, content,
            "{name}: content of `{rel_path}` after revert"
        );
    }
    for rel_path in string_array(&expected["absent"]) {
        assert!(
            !root.join(&rel_path).exists(),
            "{name}: `{rel_path}` must be absent after revert"
        );
    }
    assert_eq!(
        post_revert_status(executor, root),
        expected["status"].as_str().expect("post-revert status"),
        "{name}: post-revert git status"
    );
}

#[test]
fn fixture_cases_match_shared_expectations() {
    let fixtures = load_fixtures();
    let executor = LocalGitExecutor;
    let cases = fixtures["cases"].as_array().expect("fixture cases array");
    assert!(
        !cases.is_empty(),
        "fixtures/cases.json should contain cases"
    );
    for case in cases {
        run_fixture_case(&executor, case);
    }
}

#[test]
fn metadata_blob_matches_shared_expectations() {
    let fixtures = load_fixtures();
    let executor = LocalGitExecutor;
    let metadata = &fixtures["metadata"];
    let expected = &metadata["expected"];
    let blob = metadata["blob"].as_str().expect("metadata blob");

    let entries = parse_metadata(blob);
    let expected_entries = expected["entries"]
        .as_array()
        .expect("expected metadata entries");
    assert_eq!(
        entries.len(),
        expected_entries.len(),
        "metadata entry count"
    );
    for (actual, expected) in entries.iter().zip(expected_entries) {
        assert_eq!(
            actual.ref_name,
            expected["ref"].as_str().expect("metadata ref"),
            "metadata ref"
        );
        assert_eq!(
            actual.kind,
            expected["kind"].as_str().expect("metadata kind"),
            "metadata kind"
        );
        assert_eq!(
            actual.entry_id,
            optional_string(&expected["entryId"]),
            "metadata entryId"
        );
        assert_eq!(
            actual.turn_index,
            expected["turnIndex"].as_i64(),
            "metadata turnIndex"
        );
        assert_eq!(
            actual.timestamp,
            expected["timestamp"].as_i64().expect("metadata timestamp"),
            "metadata timestamp"
        );
        assert_eq!(
            actual.preview,
            expected["preview"].as_str().expect("metadata preview"),
            "metadata preview"
        );
    }

    let refs = string_array(&metadata["refs"]);
    let default_target = resolve_revert_target(None, &entries, &refs).expect("default target");
    assert_eq!(
        u64::from(default_target.id),
        expected["defaultTarget"]["id"]
            .as_u64()
            .expect("default target id"),
        "default target id"
    );
    assert_eq!(
        snapshot_ref(default_target.id),
        expected["defaultTarget"]["ref"]
            .as_str()
            .expect("default target ref"),
        "default target ref"
    );

    let explicit = resolve_revert_target(Some("#0003"), &entries, &refs).expect("explicit target");
    assert_eq!(
        u64::from(explicit.id),
        expected["explicitTarget"]["id"]
            .as_u64()
            .expect("explicit target id"),
        "explicit target id"
    );
    assert_eq!(
        snapshot_ref(explicit.id),
        expected["explicitTarget"]["ref"]
            .as_str()
            .expect("explicit target ref"),
        "explicit target ref"
    );

    // Read the same blob back through `refs/pi/meta` using real git.
    let scratch = ScratchRepo::new("metadata");
    let root = scratch.path();
    init_repo(&executor, root);
    write_file(root, "tracked.txt", "base\n");
    commit_all(&executor, root);
    let repo = discover_repo(&executor, path_str(root)).expect("discover metadata repo");
    let meta_file = Path::new(&repo.git_dir).join("fixture-meta.json");
    std::fs::write(&meta_file, blob).expect("write temporary metadata blob");
    let blob_oid = git_line(
        &executor,
        &repo.toplevel,
        &["hash-object", "-w", path_str(&meta_file)],
    )
    .expect("hash metadata blob");
    std::fs::remove_file(&meta_file).expect("remove temporary metadata blob");
    git(
        &executor,
        &repo.toplevel,
        &["update-ref", META_REF, &blob_oid],
    )
    .expect("store metadata ref");
    let read_back = read_snapshot_metadata(&executor, &repo).expect("read metadata ref");
    assert_eq!(
        read_back, entries,
        "git metadata reader matches parsed blob"
    );
}

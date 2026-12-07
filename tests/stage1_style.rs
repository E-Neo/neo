//! Enforce the per-file line ceiling for the Stage 1 sources.
//!
//! The ceiling is a ratchet: a file over the limit must be listed in `ALLOW`,
//! and an allowlisted file that is now within the limit must be removed from
//! the list. This keeps the compiler from regrowing into giant files while the
//! remaining splits land.

use std::fs;
use std::path::{Path, PathBuf};

const MAX_LINES: usize = 1000;

/// Files that still exceed the ceiling. Shrink this list; never grow it.
const ALLOW: &[&str] = &[
    "stage1/elab.neo",
    "stage1/kernel/core.neo",
    "stage1/codegen/mod.neo",
    "stage1/frontend/full_parser.neo",
    "stage1/kernel/pool_check.neo",
    "stage1/frontend/resolve.neo",
    "stage1/kernel/pool_eval.neo",
];

fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(path).expect("read stage1 directory") {
        let entry = entry.expect("directory entry");
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("neo") {
            out.push(path);
        }
    }
}

#[test]
fn stage1_files_stay_within_line_budget() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect(&root.join("stage1"), &mut files);
    files.sort();

    let mut offenders = Vec::new();
    let mut fixed = Vec::new();
    for path in files {
        let relative = path
            .strip_prefix(&root)
            .expect("path under repository")
            .to_string_lossy()
            .replace('\\', "/");
        let lines = fs::read_to_string(&path)
            .expect("read Stage 1 source")
            .lines()
            .count();
        if lines > MAX_LINES {
            if !ALLOW.contains(&relative.as_str()) {
                offenders.push(format!("{relative} ({lines} lines)"));
            }
        } else if ALLOW.contains(&relative.as_str()) {
            fixed.push(relative);
        }
    }

    assert!(
        offenders.is_empty(),
        "Stage 1 files over {MAX_LINES} lines: {offenders:?}"
    );
    assert!(
        fixed.is_empty(),
        "these files now fit the budget; remove them from ALLOW: {fixed:?}"
    );
}

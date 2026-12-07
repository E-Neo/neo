//! Shared helpers for the Stage 1 self-hosting tests: expand `mod name;`
//! declarations into inline modules so the whole compiler is one source file.

use std::fs;
use std::path::{Path, PathBuf};

fn module_file(dir: &Path, name: &str) -> PathBuf {
    let flat = dir.join(format!("{name}.neo"));
    if flat.is_file() {
        return flat;
    }
    let nested = dir.join(name).join("mod.neo");
    if nested.is_file() {
        return nested;
    }
    panic!("cannot find module `{name}` under {}", dir.display());
}

fn strip_test_functions(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    let mut depth = 0i32;
    let mut seen_open = false;
    let mut in_string = false;
    let mut escape = false;

    for line in text.lines() {
        let trimmed = line.trim_start();
        if !skipping {
            let decl = trimmed
                .strip_prefix("pub fn ")
                .or_else(|| trimmed.strip_prefix("fn "));
            if let Some(rest) = decl {
                let name = rest.split(['(', '[']).next().unwrap_or("").trim();
                if name.starts_with("demo_")
                    || name.starts_with("debug_")
                    || name.ends_with("_demo")
                {
                    skipping = true;
                    depth = 0;
                    seen_open = false;
                    in_string = false;
                    escape = false;
                } else {
                    out.push_str(line);
                    out.push('\n');
                    continue;
                }
            } else {
                out.push_str(line);
                out.push('\n');
                continue;
            }
        }

        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            if in_string {
                if escape {
                    escape = false;
                } else if ch == '\\' {
                    escape = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            if ch == '"' {
                in_string = true;
                continue;
            }
            if ch == '/' && chars.peek() == Some(&'/') {
                break;
            }
            if ch == '{' {
                depth += 1;
                seen_open = true;
            } else if ch == '}' {
                depth -= 1;
                if seen_open && depth <= 0 {
                    skipping = false;
                    break;
                }
            }
        }
    }
    out
}

pub fn expand(path: &Path, dir: &Path) -> String {
    let raw = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let text = strip_test_functions(&raw);
    let mut out = String::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let decl = trimmed
            .strip_prefix("pub mod ")
            .or_else(|| trimmed.strip_prefix("mod "));
        if let Some(rest) = decl
            && let Some(name) = rest.strip_suffix(';')
        {
            let name = name.trim();
            if name == "probe" {
                continue;
            }
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                let child = module_file(dir, name);
                let child_dir = if child.file_name().and_then(|n| n.to_str()) == Some("mod.neo") {
                    child.parent().unwrap().to_path_buf()
                } else {
                    dir.to_path_buf()
                };
                out.push_str("mod ");
                out.push_str(name);
                out.push_str(" {\n");
                out.push_str(&expand(&child, &child_dir));
                out.push_str("\n}\n");
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The compiler modules (`kernel`, `frontend`, `elab`, `codegen`) expanded
/// into one source file, without the driver tail.
pub fn self_source() -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1");
    let mut out = String::new();
    for (name, file) in [
        ("kernel", "kernel/mod.neo"),
        ("frontend", "frontend/mod.neo"),
        ("elab", "elab/mod.neo"),
        ("codegen", "codegen/mod.neo"),
    ] {
        let path = root.join(file);
        let dir = path.parent().unwrap().to_path_buf();
        out.push_str("mod ");
        out.push_str(name);
        out.push_str(" {\n");
        out.push_str(&expand(&path, &dir));
        out.push_str("\n}\n");
    }
    out
}

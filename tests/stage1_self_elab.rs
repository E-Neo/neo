//! Stage 1 self-elaboration harness: expand file modules into inline modules,
//! then ask the Stage 1 elaborator to accept the whole compiler source.

#![cfg(not(target_family = "wasm"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use neo::core::PrimLit;
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::{force, vapp};
use neo::prelude::new_globals;
use neo::value::{V, Val};

fn with_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(f)
        .expect("spawn worker")
        .join()
        .expect("worker");
}

fn load(relative: &str) -> Globals {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative);
    let program = neo::load::parse_file(path).expect("load Stage 1 source");
    let mut globals = new_globals().expect("prelude");
    elaborate_program(&mut globals, &program).expect("elaborate Stage 1 source");
    globals
}

fn bytes_value(bytes: &[u8]) -> V {
    Rc::new(Val::PrimLit(PrimLit::Bytes(Rc::from(bytes))))
}

fn call_bytes(globals: &Globals, name: &str, bytes: &[u8]) -> V {
    let function: V = Rc::new(Val::Glob(name.to_string()));
    force(globals, vapp(globals, function, bytes_value(bytes)))
}

fn u32_of(value: &V) -> u32 {
    match &**value {
        Val::PrimLit(PrimLit::U32(n)) => *n,
        other => panic!("expected U32, got {other:?}"),
    }
}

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

fn expand(path: &Path, dir: &Path) -> String {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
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

fn self_source() -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1");
    expand(&root.join("driver.neo"), &root)
}

#[test]
#[ignore = "self-elaboration currently stops at kernel::core::eval with fuel exhaustion"]
fn stage1_elaborates_its_own_source() {
    with_stack(|| {
        let source = self_source();
        let globals = load("stage1/driver.neo");
        let verdict = u32_of(&call_bytes(&globals, "elab::verdict", source.as_bytes()));
        if verdict != 1 {
            let code = u32_of(&call_bytes(
                &globals,
                "elab::verdict_code",
                source.as_bytes(),
            ));
            panic!(
                "Stage 1 rejected its own source (code {code}), {} bytes",
                source.len()
            );
        }
    });
}

#[test]
#[ignore = "diagnostic helper for the self-elaboration harness"]
fn locate_first_failure() {
    with_stack(|| {
        let source = self_source();
        let globals = load("stage1/driver.neo");
        let name = match &*call_bytes(&globals, "elab::debug_fail_name", source.as_bytes()) {
            Val::PrimLit(PrimLit::Str(bytes)) => String::from_utf8(bytes.to_vec()).unwrap(),
            other => panic!("expected String, got {other:?}"),
        };
        println!("first failure: {name}");
    });
}

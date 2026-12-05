//! Stage 1 self-elaboration harness: expand file modules into inline modules,
//! then ask the Stage 1 elaborator to accept the whole compiler source.

#![cfg(not(target_family = "wasm"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct CountingAlloc;
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOC_BYTES.fetch_add(new_size, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: CountingAlloc = CountingAlloc;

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

fn text_of(value: &V) -> String {
    match &**value {
        Val::PrimLit(PrimLit::Str(bytes)) => String::from_utf8(bytes.to_vec()).unwrap(),
        other => format!("{other:?}"),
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

fn expand(path: &Path, dir: &Path) -> String {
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

fn self_source() -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1");
    let mut out = String::new();
    for (name, file) in [
        ("kernel", "kernel/mod.neo"),
        ("frontend", "frontend/mod.neo"),
        ("elab", "elab.neo"),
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

#[test]
#[ignore = "dump the expanded self source for native experiments"]
fn dump_self_source() {
    let source = self_source();
    let path = std::env::temp_dir().join("neo-self-source.neo");
    std::fs::write(path, &source).expect("write self source");
    println!("wrote {} bytes", source.len());
}

#[test]
#[ignore = "slow under the native interpreter; the wasm test below is the gate"]
fn stage1_elaborates_its_own_source() {
    with_stack(|| {
        let source = self_source();
        let globals = load("stage1/driver.neo");
        let report = text_of(&call_bytes(&globals, "elab::debug_run", source.as_bytes()));
        if !report.starts_with("ok:0") {
            panic!(
                "Stage 1 rejected its own source ({report}), {} bytes",
                source.len()
            );
        }
    });
}

#[test]
fn selfhost_probe_accepts_own_source() {
    with_stack(|| {
        let source = self_source();
        let dir = std::env::temp_dir().join(format!("neo-selfhost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("self.neo"), source.as_bytes()).expect("write self source");

        let globals = load("stage1/selfhost_probe.neo");
        let wasm = dir.join("selfhost.wasm");
        neo::codegen::build_component(&globals, &wasm).expect("build selfhost component");

        let out = std::process::Command::new("wasmtime")
            .arg("-W")
            .arg("max-wasm-stack=536870912")
            .arg("--dir")
            .arg(&dir)
            .arg(&wasm)
            .arg(dir.join("self.neo"))
            .output()
            .expect("run selfhost probe");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            out.status.code(),
            Some(0),
            "selfhost probe rejected its own source; stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0");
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

#[test]
fn compiled_stage1_elaborates_a_program() {
    with_stack(|| {
        let source = self_source();
        let program = format!(
            "{source}\nfn main(): U32 {{\n  elab::verdict_code(b\"fn f(): U32 {{\\n  1u32\\n}}\\n\")\n}}\n"
        );
        let dir = std::env::temp_dir().join(format!("neo-compiled-stage1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let input = dir.join("self.neo");
        fs::write(&input, program.as_bytes()).expect("write self source");
        let globals = load("stage1/build_probe.neo");
        let probe = dir.join("build_probe.wasm");
        neo::codegen::build_component(&globals, &probe).expect("build probe component");
        let output = dir.join("stage1.wasm");
        let run = Command::new("wasmtime")
            .arg("-W")
            .arg("max-wasm-stack=536870912")
            .arg("--dir")
            .arg(&dir)
            .arg(&probe)
            .arg(&input)
            .arg(&output)
            .output()
            .expect("run build probe");
        assert_eq!(
            run.status.code(),
            Some(0),
            "build probe failed: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let shell_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("crates/neo-codegen/src/component_shell.wasm");
        let shell = fs::read(&shell_path).expect("read component shell");
        let core = fs::read(&output).expect("read generated module");
        let component =
            neo::codegen::splice_core_module(&shell, &core).expect("splice generated module");
        let component_path = dir.join("stage1.component.wasm");
        fs::write(&component_path, &component).expect("write component");
        let run = Command::new("wasmtime")
            .arg("-W")
            .arg("max-wasm-stack=536870912")
            .arg(&component_path)
            .output()
            .expect("run generated component");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            run.status.code(),
            Some(0),
            "generated module rejected the program: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    });
}

#[test]
#[ignore = "diagnostic probe for surface.neo"]
fn surface_module_probe() {
    with_stack(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1");
        let text = fs::read_to_string(root.join("frontend/surface.neo")).expect("surface");
        let source = format!("mod frontend {{\n  mod surface {{\n{text}\n  }}\n}}\n");
        let globals = load("stage1/driver.neo");
        let name = match &*call_bytes(&globals, "elab::debug_fail_name", source.as_bytes()) {
            Val::PrimLit(PrimLit::Str(bytes)) => String::from_utf8(bytes.to_vec()).unwrap(),
            other => format!("{other:?}"),
        };
        println!("surface probe: {name}");
    });
}

#[test]
#[ignore = "diagnostic probe for the frontend subtree"]
fn frontend_self_probe() {
    with_stack(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1");
        let dir = root.join("frontend");
        let source = format!(
            "mod frontend {{\n{}\n}}\n",
            expand(&dir.join("mod.neo"), &dir)
        );
        let globals = load("stage1/driver.neo");
        let report = text_of(&call_bytes(&globals, "elab::debug_run", source.as_bytes()));
        println!("frontend probe: {report}");
        if !report.starts_with("ok:0") {
            let detail = text_of(&call_bytes(
                &globals,
                "elab::debug_fail_name",
                source.as_bytes(),
            ));
            println!("frontend detail: {detail}");
        }
    });
}

fn cut_kernel_branch(source: &str, start: &str, end: &str) -> String {
    let i = source.find(start).expect("start marker");
    let j = source[i..].find(end).expect("end marker") + i;
    let mut out = String::new();
    out.push_str(&source[..i]);
    out.push_str(start);
    out.push_str("Err(Unsupported)\n");
    out.push_str(&source[j..]);
    out
}

#[test]
#[ignore = "diagnostic probe for the kernel check branches"]
fn kernel_check_bisect() {
    with_stack(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1");
        let dir = root.join("kernel");
        let base = format!(
            "mod kernel {{\n{}\n}}\n",
            expand(&dir.join("mod.neo"), &dir)
        );
        let variants = [
            ("full", base.clone()),
            (
                "no_lam",
                cut_kernel_branch(
                    &base,
                    "      Lam(name, dom, body) => match expected {",
                    "      ReflTm(value) => match expected {",
                ),
            ),
            (
                "no_refl",
                cut_kernel_branch(
                    &base,
                    "      ReflTm(value) => match expected {",
                    "      J(_, lhs, rhs, proof, motive, refl_case) =>",
                ),
            ),
            (
                "no_j",
                cut_kernel_branch(
                    &base,
                    "      J(_, lhs, rhs, proof, motive, refl_case) =>",
                    "      Var(_) => check_infer(",
                ),
            ),
            (
                "no_match",
                cut_kernel_branch(
                    &base,
                    "      Match(scrut, branches) => check_match(",
                    "      TBrNil => check_infer(",
                ),
            ),
        ];
        let globals = load("stage1/driver.neo");
        for (name, source) in variants {
            let report = text_of(&call_bytes(&globals, "elab::debug_run", source.as_bytes()));
            println!("kernel check {name}: {report}");
        }
    });
}

#[test]
#[ignore = "diagnostic probe for nested super uses"]
fn nested_use_probe() {
    with_stack(|| {
        let source = "mod frontend {\n  mod surface {\n    enum Surf {\n      SNil\n      SCons(Surf, Surf)\n    }\n    fn scons(head: Surf, tail: Surf): Surf {\n      SCons(head, tail)\n    }\n  }\n  mod other {\n    use super::surface::Surf\n    fn f(x: Surf): Surf {\n      x\n    }\n  }\n}\n";
        let globals = load("stage1/driver.neo");
        let name = match &*call_bytes(&globals, "elab::debug_fail_name", source.as_bytes()) {
            Val::PrimLit(PrimLit::Str(bytes)) => String::from_utf8(bytes.to_vec()).unwrap(),
            other => format!("{other:?}"),
        };
        println!("nested use probe: {name}");
    });
}

#[test]
#[ignore = "diagnostic probe for the kernel subtree"]
fn kernel_self_probe() {
    with_stack(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1");
        let dir = root.join("kernel");
        let source = format!(
            "mod kernel {{\n{}\n}}\n",
            expand(&dir.join("mod.neo"), &dir)
        );
        let globals = load("stage1/driver.neo");
        let report = text_of(&call_bytes(&globals, "elab::debug_run", source.as_bytes()));
        println!("kernel probe: {report}");
        if !report.starts_with("ok:0") {
            let detail = text_of(&call_bytes(
                &globals,
                "elab::debug_fail_name",
                source.as_bytes(),
            ));
            println!("kernel detail: {detail}");
        }
    });
}

#[test]
#[ignore = "diagnostic probe over an arbitrary expanded source file"]
fn file_probe() {
    with_stack(|| {
        let path = std::env::var("NEO_PROBE_FILE").expect("NEO_PROBE_FILE");
        let source = std::fs::read_to_string(&path).expect("read probe file");
        let globals = load("stage1/driver.neo");
        ALLOC_BYTES.store(0, Ordering::Relaxed);
        ALLOC_COUNT.store(0, Ordering::Relaxed);
        let started = std::time::Instant::now();
        let report = text_of(&call_bytes(&globals, "elab::debug_run", source.as_bytes()));
        println!(
            "file probe: {report} alloc_bytes={} alloc_count={} elapsed={:?}",
            ALLOC_BYTES.load(Ordering::Relaxed),
            ALLOC_COUNT.load(Ordering::Relaxed),
            started.elapsed()
        );
        if !report.starts_with("ok:0") && std::env::var("NEO_PROBE_DETAIL").is_ok() {
            let detail = text_of(&call_bytes(
                &globals,
                "elab::debug_fail_name",
                source.as_bytes(),
            ));
            println!("file detail: {detail}");
        }
    });
}

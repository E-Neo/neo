//! Stage 1 self-elaboration harness: expand file modules into inline modules,
//! then ask the Stage 1 elaborator to accept the whole compiler source.

#![cfg(not(target_family = "wasm"))]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;

use neo::core::PrimLit;
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::{force, vapp};
use neo::prelude::new_globals;
use neo::value::{V, Val};

mod common;

use common::self_source;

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

fn verdict(globals: &Globals, source: &str) -> u32 {
    match &*call_bytes(globals, "elab::verdict_code", source.as_bytes()) {
        Val::PrimLit(PrimLit::U32(n)) => *n,
        other => panic!("expected U32 verdict, got {other:?}"),
    }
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
        let report = verdict(&globals, &source);
        if report != 0 {
            panic!(
                "Stage 1 rejected its own source (code {report}), {} bytes",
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
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "");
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

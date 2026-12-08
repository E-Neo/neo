//! Stage 1 self-elaboration harness: load the compiler modules and a small
//! probe, build it, and run the probe under wasmtime.

#![cfg(not(target_family = "wasm"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::rc::Rc;

use neo::core::PrimLit;
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::{force, vapp};
use neo::prelude::new_globals;
use neo::value::{V, Val};

mod common;

use common::self_source;

/// Appended to the compiler modules to make a component that reports whether
/// the self-hosted elaborator accepts the expanded compiler source.
const SELFHOST_PROBE: &str = r#"
fn after_read(r: Result[Bytes, IoError]): IO[U32] {
  match r {
    Ok(bytes) => IO::pure(elab::verdict_code(bytes))
    Err(e) => IO::bind(
      stderr::write("error: ".concat(frontend::loader::io_message(e)).concat("\n")),
      fn(_done: Result[Unit, IoError]) => IO::pure(99u32)
    )
  }
}

fn after_args(args: List[String]): IO[U32] {
  match args {
    Cons(path, rest) => IO::bind(file::read(path), after_read)
    Nil => IO::pure(98u32)
  }
}

fn main(): IO[U32] {
  IO::bind(env::args(), after_args)
}
"#;

/// Appended to the compiler modules to make a component that compiles a
/// program to a core module, like the self-hosted driver does.
const BUILD_PROBE: &str = r#"
fn after_write(r: Result[Unit, IoError]): IO[String] {
  match r {
    Ok(_) => IO::pure("wrote")
    Err(e) => IO::bind(
      stderr::write("error: ".concat(frontend::loader::io_message(e)).concat("\n")),
      fn(_done: Result[Unit, IoError]) => IO::pure("write-error")
    )
  }
}

fn after_read(output: String, r: Result[Bytes, IoError]): IO[String] {
  match r {
    Ok(bytes) => match codegen::compile_source(100000u32, bytes) {
      Ok(wasm) => IO::bind(
        file::write(output, wasm),
        fn(done: Result[Unit, IoError]) => after_write(done)
      )
      Err(e) => IO::bind(
        stderr::write("error: ".concat(codegen::lower_message(e)).concat("\n")),
        fn(_done: Result[Unit, IoError]) => IO::pure("lower-error")
      )
    }
    Err(e) => IO::bind(
      stderr::write("error: ".concat(frontend::loader::io_message(e)).concat("\n")),
      fn(_done: Result[Unit, IoError]) => IO::pure("read-error")
    )
  }
}

fn after_args(args: List[String]): IO[String] {
  match args {
    Cons(path, rest) => match rest {
      Cons(output, _) => IO::bind(
        file::read(path),
        fn(r: Result[Bytes, IoError]) => after_read(output, r)
      )
      Nil => IO::pure("no-output")
    }
    Nil => IO::pure("no-args")
  }
}

fn main(): IO[String] {
  IO::bind(env::args(), after_args)
}
"#;

fn with_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(f)
        .expect("spawn worker")
        .join()
        .expect("worker");
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn load_path(path: &Path) -> Globals {
    let program = neo::load::parse_file(path).expect("load Stage 1 source");
    let mut globals = new_globals().expect("prelude");
    elaborate_program(&mut globals, &program).expect("elaborate Stage 1 source");
    globals
}

fn load(relative: &str) -> Globals {
    load_path(&repo().join(relative))
}

/// Load `stage1/` modules plus `tail`, mirroring the module tree in a temp
/// directory so the real file loader sees the module declarations.
fn load_probe(name: &str, modules: &[&str], tail: &str) -> Globals {
    let root = repo().join("stage1");
    let dir = std::env::temp_dir().join(format!("neo-probe-src-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("probe source dir");
    for module in modules {
        std::os::unix::fs::symlink(root.join(module), dir.join(module)).expect("link module");
    }
    let mut source = String::new();
    for module in modules {
        source.push_str("mod ");
        source.push_str(module);
        source.push_str(";\n");
    }
    source.push_str(tail);
    fs::write(dir.join("probe.neo"), source).expect("write probe");
    let globals = load_path(&dir.join("probe.neo"));
    let _ = fs::remove_dir_all(&dir);
    globals
}

/// Run a probe with `dir` as the working directory and as the only preopen.
/// Guest paths stay relative, so the test does not depend on how the runtime
/// maps an absolute host path into the guest namespace.
fn run_probe(dir: &Path, wasm: &Path, args: &[&str]) -> Output {
    Command::new("wasmtime")
        .current_dir(dir)
        .arg("-W")
        .arg("max-wasm-stack=536870912")
        .arg("--dir")
        .arg(".")
        .arg(wasm)
        .args(args)
        .output()
        .expect("run probe")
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

        let globals = load_probe("selfhost", &["kernel", "frontend", "elab"], SELFHOST_PROBE);
        let wasm = dir.join("selfhost.wasm");
        neo::codegen::build_component(&globals, &wasm).expect("build selfhost component");

        let out = run_probe(&dir, &wasm, &["self.neo"]);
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
        fs::write(dir.join("self.neo"), program.as_bytes()).expect("write self source");

        let modules = ["kernel", "frontend", "elab", "codegen"];
        let globals = load_probe("build", &modules, BUILD_PROBE);
        let probe = dir.join("build_probe.wasm");
        neo::codegen::build_component(&globals, &probe).expect("build probe component");

        let run = run_probe(&dir, &probe, &["self.neo", "stage1.wasm"]);
        assert_eq!(
            run.status.code(),
            Some(0),
            "build probe failed: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let output = dir.join("stage1.wasm");
        let shell_path = repo().join("crates/neo-codegen/src/component_shell.wasm");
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
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            run.status.code(),
            Some(0),
            "generated module rejected the program: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    });
}

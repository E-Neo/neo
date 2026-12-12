//! End-to-end Stage 1 code generation: elaborate a program with the
//! self-hosted front end, lower it with the self-hosted backend, splice the
//! component shell, and run the result under wasmtime.
//!
//! This covers index reads, index writes, field and positional writes, nested
//! writes through a unique borrow, and fixed-length array writes.

#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;
use std::process::Command;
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

fn apply_u32_bytes(globals: &Globals, name: &str, fuel: u32, bytes: &[u8]) -> V {
    let function: V = Rc::new(Val::Glob(name.to_string()));
    let fuel: V = Rc::new(Val::PrimLit(PrimLit::U32(fuel)));
    let step: V = force(globals, vapp(globals, function, fuel));
    force(globals, vapp(globals, step, bytes_value(bytes)))
}

fn payload(globals: &Globals, name: &str, value: V) -> V {
    let function: V = Rc::new(Val::Glob(name.to_string()));
    force(globals, vapp(globals, function, value))
}

fn expect_ok_bytes(globals: &Globals, value: V, what: &str, message_fn: &str) -> Vec<u8> {
    match &*value {
        Val::Ctor(_, index, args) if *index == 0 => match args.last() {
            Some(last) => match &**last {
                Val::PrimLit(PrimLit::Bytes(bytes)) => bytes.to_vec(),
                other => panic!("{what}: expected bytes, got {other:?}"),
            },
            None => panic!("{what}: missing payload"),
        },
        Val::Ctor(_, _, args) => {
            let message = args
                .last()
                .cloned()
                .map(|arg| payload(globals, message_fn, arg));
            panic!("{what}: failed: {message:?}");
        }
        other => panic!("{what}: expected a result, got {other:?}"),
    }
}

#[test]
fn stage1_runs_index_and_assignment() {
    with_stack(|| {
        let globals = load("stage1/driver.neo");
        let source = br#"
struct Inner {
  v: U32,
}

struct Outer {
  inner: Inner,
}

fn bump(o: &mut Outer): Unit {
  o.inner.v = o.inner.v + 1u32
}

fn main(): IO[U32] {
  let xs: List[U32] = Cons(1u32, Cons(2u32, Cons(3u32, Nil)))
  let mut a = xs.to_vec()
  a[1u32] = a[0u32] + 10u32
  let mut o = Outer { inner: Inner { v: 40u32 } }
  let u = bump(o)
  let ps: List[Inner] = Cons(Inner { v: 1u32 }, Nil)
  let mut vs = ps.to_vec()
  vs[0u32].v = 5u32
  match xs.to_vec().to_array() {
    APair(n, arr) => {
      let mut b = arr
      b[2u32] = a[1u32]
      IO::pure(a[1u32] + b[2u32] + o.inner.v + b.length() + vs[0u32].v)
    }
  }
}
"#;
        let core = expect_ok_bytes(
            &globals,
            apply_u32_bytes(&globals, "codegen::compile_source", 100_000, source),
            "compile",
            "codegen::lower_message",
        );
        let shell = force(
            &globals,
            Rc::new(Val::Glob("codegen::shell::shell".to_string())),
        );
        let shell = match &*shell {
            Val::PrimLit(PrimLit::Bytes(bytes)) => bytes.to_vec(),
            other => panic!("shell: expected bytes, got {other:?}"),
        };
        let function: V = Rc::new(Val::Glob("codegen::component::splice".to_string()));
        let step: V = force(&globals, vapp(&globals, function, bytes_value(&shell)));
        let spliced = force(&globals, vapp(&globals, step, bytes_value(&core)));
        let wasm = expect_ok_bytes(
            &globals,
            spliced,
            "splice",
            "codegen::component::splice_message",
        );
        let path = std::env::temp_dir().join(format!("neo-stage1-run-{}.wasm", std::process::id()));
        std::fs::write(&path, wasm).expect("write component");
        let out = Command::new("wasmtime")
            .arg(&path)
            .output()
            .expect("run wasmtime");
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            out.status.code(),
            Some(71),
            "component failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    });
}

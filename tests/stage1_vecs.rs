//! Stage 1 must itself elaborate the vector method surface (`to_vec`, `get`,
//! `length`). This exercises the Stage 1 kernel `Vec[T]` rule and the Stage 1
//! method table, not the Rust prelude.

#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;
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

fn call_bytes(globals: &Globals, name: &str, bytes: &[u8]) -> V {
    let function: V = Rc::new(Val::Glob(name.to_string()));
    let argument: V = Rc::new(Val::PrimLit(PrimLit::Bytes(Rc::from(bytes))));
    force(globals, vapp(globals, function, argument))
}

fn verdict(globals: &Globals, source: &str) -> u32 {
    match &*call_bytes(globals, "elab::verdict_code", source.as_bytes()) {
        Val::PrimLit(PrimLit::U32(n)) => *n,
        other => panic!("expected U32 verdict, got {other:?}"),
    }
}

#[test]
fn stage1_elaborates_vec_methods() {
    with_stack(|| {
        let globals = load("stage1/driver.neo");
        let cases: [(&str, &str); 7] = [
            ("ann", "fn f(a: Vec[U32]): U32 {\n  0u32\n}\n"),
            ("len", "fn f(a: Vec[U32]): U32 {\n  a.length()\n}\n"),
            ("get", "fn f(a: Vec[U32]): U32 {\n  a.get(0u32)\n}\n"),
            (
                "mutate",
                "fn f(xs: List[U32]): U32 {\n  let mut a = xs.to_vec()\n  let p = a.push(40u32)\n  let s = a.set(0u32, 99u32)\n  a.get(0u32) + a.length()\n}\n",
            ),
            (
                "to_vec",
                "fn g(xs: List[U32]): Vec[U32] {\n  xs.to_vec()\n}\n",
            ),
            (
                "full",
                "fn f(xs: List[U32]): U32 {\n  let a = xs.to_vec()\n  a.get(0u32) + a.length()\n}\n",
            ),
            (
                "truncate",
                "fn f(xs: List[U32]): U32 {\n  let mut a = xs.to_vec()\n  let t = a.truncate(1u32)\n  a.length()\n}\n",
            ),
        ];
        for (name, source) in cases {
            assert_eq!(verdict(&globals, source), 0, "vec case `{name}` failed");
        }
    });
}

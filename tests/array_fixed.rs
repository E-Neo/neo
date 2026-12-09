//! Fixed-length `Array[T, n]` primitive: length-indexed view over a `Vec`.

#![cfg(not(target_family = "wasm"))]

use std::rc::Rc;

use neo::core::PrimLit;
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::force;
use neo::parser::parse_source;
use neo::prelude::new_globals;
use neo::value::{V, Val};

fn define(src: &str) -> Globals {
    let mut globals = new_globals().expect("prelude");
    let ast = parse_source(src).expect("parse");
    elaborate_program(&mut globals, &ast).expect("elaborate");
    globals
}

fn call(globals: &Globals, name: &str) -> V {
    force(globals, Rc::new(Val::Glob(name.to_string())))
}

fn expect_u32(globals: &Globals, name: &str, want: u32) {
    match &*call(globals, name) {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, want),
        other => panic!("expected U32 {want}, got {other:?}"),
    }
}

#[test]
fn to_array_tracks_length_and_index() {
    let globals = define(
        "fn probe(): U32 {\n  let xs: List[U32] = Cons(4u32, Cons(5u32, Cons(6u32, Nil)))\n  match xs.to_vec().to_array() {\n    APair(n, a) => match a.get(1u32) {\n      Some(x) => a.length() * 10u32 + x\n      None => 0u32\n    }\n  }\n}\n",
    );
    expect_u32(&globals, "probe", 35);
}

#[test]
fn array_get_is_bounds_checked() {
    let globals = define(
        "fn probe(): U32 {\n  let xs: List[U32] = Cons(1u32, Cons(2u32, Nil))\n  match xs.to_vec().to_array() {\n    APair(n, a) => match a.get(9u32) {\n      Some(_) => 99u32\n      None => a.length()\n    }\n  }\n}\n",
    );
    expect_u32(&globals, "probe", 2);
}

#[test]
fn array_elements_can_be_assigned() {
    let globals = define(
        "fn probe(): U32 {\n  let xs: List[U32] = Cons(4u32, Cons(5u32, Cons(6u32, Nil)))\n  match xs.to_vec().to_array() {\n    APair(n, a) => {\n      let mut b = a\n      b[1u32] = 9u32\n      b[1u32] * 10u32 + b.length()\n    }\n  }\n}\n",
    );
    expect_u32(&globals, "probe", 93);
}

#[test]
fn array_set_method_reports_success() {
    let globals = define(
        "fn probe(): U32 {\n  let xs: List[U32] = Cons(4u32, Cons(5u32, Cons(6u32, Nil)))\n  match xs.to_vec().to_array() {\n    APair(n, a) => {\n      let mut b = a\n      match b.set(1u32, 9u32) {\n        Some(_) => match b.get(1u32) {\n          Some(x) => x\n          None => 0u32\n        }\n        None => 0u32\n      }\n    }\n  }\n}\n",
    );
    expect_u32(&globals, "probe", 9);
}

#[test]
fn fixed_array_writes_in_generated_code() {
    use std::process::Command;

    let globals = define(
        "fn main(): IO[U32] {\n  let xs: List[U32] = Cons(4u32, Cons(5u32, Cons(6u32, Nil)))\n  match xs.to_vec().to_array() {\n    APair(n, a) => {\n      let mut b = a\n      b[1u32] = 9u32\n      IO::pure(b[1u32] * 10u32 + b.length())\n    }\n  }\n}\n",
    );
    let dir = std::env::temp_dir().join("neo-array-fixed-tests");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(format!("fixed-write-{}.wasm", std::process::id()));
    neo::codegen::build_component(&globals, &path).expect("codegen");

    let Ok(out) = Command::new("wasmtime").arg(&path).output() else {
        return;
    };
    assert!(
        out.stderr.is_empty(),
        "wasmtime failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(93));
}

#[test]
fn array_assignment_requires_a_mutable_place() {
    let mut globals = new_globals().expect("prelude");
    let ast = parse_source(
        "fn probe(): U32 {\n  let xs: List[U32] = Nil\n  match xs.to_vec().to_array() {\n    APair(n, a) => {\n      a[0u32] = 1u32\n      a.length()\n    }\n  }\n}\n",
    )
    .expect("parse");
    let err = elaborate_program(&mut globals, &ast).expect_err("should reject");
    assert!(
        err.message
            .contains("cannot assign through an immutable place"),
        "unexpected error: {}",
        err.message
    );
}

#[test]
fn empty_array_is_well_typed() {
    let globals = define(
        "fn probe(): U32 {\n  let xs: List[U32] = Nil\n  match xs.to_vec().to_array() {\n    APair(n, a) => a.length()\n  }\n}\n",
    );
    expect_u32(&globals, "probe", 0);
}

#[test]
fn fixed_array_runs_in_generated_code() {
    use std::process::Command;

    let globals = define(
        "fn main(): IO[U32] {\n  let xs: List[U32] = Cons(4u32, Cons(5u32, Cons(6u32, Nil)))\n  match xs.to_vec().to_array() {\n    APair(n, a) => match a.get(1u32) {\n      Some(x) => IO::pure(a.length() * 10u32 + x)\n      None => IO::pure(0u32)\n    }\n  }\n}\n",
    );
    let dir = std::env::temp_dir().join("neo-array-fixed-tests");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(format!("fixed-{}.wasm", std::process::id()));
    neo::codegen::build_component(&globals, &path).expect("codegen");

    let Ok(out) = Command::new("wasmtime").arg(&path).output() else {
        return;
    };
    assert!(
        out.stderr.is_empty(),
        "wasmtime failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(35));
}

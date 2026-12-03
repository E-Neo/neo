//! Regression coverage for two Stage 1 elaborator gaps found while bootstrapping:
//!
//! 1. `let x: T = value` must elaborate `value` in check mode against `T`, so a
//!    parameterized constructor such as `Nil` can use the annotation.
//! 2. A lambda checked against a function type must propagate the Pi codomain
//!    into its body, so a `match` whose arms build a parameterized inductive
//!    (e.g. `Option[_]`) is checked rather than inferred.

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
        .stack_size(256 * 1024 * 1024)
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

fn text_of(value: &V) -> String {
    match &**value {
        Val::PrimLit(PrimLit::Str(bytes)) => String::from_utf8(bytes.to_vec()).unwrap(),
        other => format!("{other:?}"),
    }
}

#[test]
fn annotated_let_checks_parameterized_constructor() {
    with_stack(|| {
        let source = "fn f(): List[U32] {\n  let e: List[U32] = Nil\n  e\n}\n";
        let globals = load("stage1/driver.neo");
        let report = text_of(&call_bytes(&globals, "elab::debug_run", source.as_bytes()));
        assert_eq!(report, "ok:0");
    });
}

#[test]
fn lambda_body_match_uses_expected_type() {
    with_stack(|| {
        let source = "fn g(n: String): Option[U32] {\n  None\n}\nfn f(): fn(String) -> Option[U32] {\n  fn(name: String) => match g(name) {\n    Some(info) => Some(info)\n    None => None\n  }\n}\n";
        let globals = load("stage1/driver.neo");
        let report = text_of(&call_bytes(&globals, "elab::debug_run", source.as_bytes()));
        assert_eq!(report, "ok:0");
    });
}

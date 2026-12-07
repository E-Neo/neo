//! Focused probes for deep and multi-column constructor patterns.

#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;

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

fn bytes_value(bytes: &[u8]) -> V {
    std::rc::Rc::new(Val::PrimLit(PrimLit::Bytes(std::rc::Rc::from(bytes))))
}

fn call_bytes(globals: &Globals, name: &str, bytes: &[u8]) -> V {
    let function: V = std::rc::Rc::new(Val::Glob(name.to_string()));
    force(globals, vapp(globals, function, bytes_value(bytes)))
}

fn verdict(globals: &Globals, source: &str) -> u32 {
    match &*call_bytes(globals, "elab::verdict_code", source.as_bytes()) {
        Val::PrimLit(PrimLit::U32(n)) => *n,
        other => panic!("expected U32 verdict, got {other:?}"),
    }
}

#[test]
fn nested_pattern_probes() {
    with_stack(|| {
        let sources = [
            (
                "one_ctor",
                r#"enum One {
  MkOne
}
fn f(o: One): One {
  match o {
    MkOne => MkOne
  }
}
"#,
            ),
            (
                "bool_match",
                r#"fn f(b: Bool): Bool {
  match b {
    True => True
    False => False
  }
}
"#,
            ),
            (
                "nat_match",
                r#"fn f(n: Nat): Nat {
  match n {
    Zero => Zero
    Succ(k) => Succ(k)
  }
}
"#,
            ),
            (
                "simple_ctor",
                r#"enum C {
  Red
  Green
}
fn f(c: C): C {
  match c {
    Red => Red
    Green => Green
  }
}
"#,
            ),
            (
                "simple_field",
                r#"enum M {
  MN
  MJust(U32)
}
fn f(m: M): M {
  match m {
    MN => MN
    MJust(x) => MJust(x)
  }
}
"#,
            ),
            (
                "simple_result",
                r#"fn f(r: Result[U32, U32]): Result[U32, U32] {
  match r {
    Ok(x) => Ok(x)
    Err(e) => Err(e)
  }
}
"#,
            ),
            (
                "no_nested",
                r#"enum V {
  A
  B(V)
}
enum R {
  Ok(V)
  Err
}
fn f(r: R): R {
  match r {
    Ok(x) => Ok(x)
    Err => Err
  }
}
"#,
            ),
            (
                "deep_var",
                r#"enum V {
  A
  B(V)
}
enum R {
  Ok(V)
  Err
}
fn f(r: R): R {
  match r {
    Ok(B(x)) => Ok(x)
    Ok(w) => Ok(w)
    Err => Err
  }
}
"#,
            ),
            (
                "deep_second_field",
                r#"fn f(xs: List[U32]): List[U32] {
  match xs {
    Cons(a, Cons(b, rest)) => Cons(a, rest)
    Cons(a, Nil) => Cons(a, Nil)
    Nil => Nil
  }
}
"#,
            ),
            (
                "deep_bind_three",
                r#"enum V {
  A
  B(V)
}
enum R {
  Ok(V)
  Err
}
fn f(r: R): R {
  match r {
    Ok(B(B(x))) => Ok(x)
    Ok(w) => Ok(w)
    Err => Err
  }
}
"#,
            ),
            (
                "deep_ctor_binding",
                r#"enum Tm {
  TNil
  TCons(Tm, Tm)
}
enum Val {
  VNil
  VCons(Val, Val)
  VApp(Val, Val)
  VConst(String)
}
enum R {
  Ok(Val)
  Err
}
fn f(t: Tm): R {
  match t {
    TNil => Ok(VNil)
    TCons(h, tl) => match f(h) {
      Ok(VApp(VConst(n), x)) => Ok(VCons(x, VNil))
      Ok(VConst(n)) => Ok(VConst(n))
      Ok(v) => Ok(v)
      Err => Err
    }
  }
}
"#,
            ),
            (
                "multi_nested_columns",
                r#"enum V {
  A
  B(V)
}
enum P {
  MkP(V, V)
}
fn f(p: P): P {
  match p {
    MkP(B(x), B(y)) => MkP(x, y)
    MkP(w, z) => MkP(w, z)
  }
}
"#,
            ),
            (
                "generic_result",
                r#"enum V {
  A
  B(V)
}
fn f(r: Result[V, V]): Result[V, V] {
  match r {
    Ok(B(x)) => Ok(x)
    Ok(w) => Ok(w)
    Err(e) => Err(e)
  }
}
"#,
            ),
            (
                "positive_function_field",
                r#"enum V {
  A
  L(fn(U32) -> V)
}
fn f(v: V): V {
  v
}
"#,
            ),
        ];
        let globals = load("stage1/driver.neo");
        for (name, source) in sources {
            let report = verdict(&globals, source);
            println!("probe {name}: {report}");
            assert_eq!(report, 0, "probe {name} failed with {report}");
        }
    });
}

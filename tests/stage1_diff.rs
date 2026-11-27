//! Stage 1 kernel verdict and type differential against the Stage 0 compiler.

#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;
use std::rc::Rc;

use neo::core::PrimLit;
use neo::elab::elaborate_program;
use neo::env::{GlobalDef, Globals};
use neo::eval::{force, vapp};
use neo::prelude::new_globals;
use neo::value::{V, Val};

fn with_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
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

fn apply_bytes(globals: &Globals, name: &str, source: &str) -> V {
    let function: V = Rc::new(Val::Glob(name.to_string()));
    force(
        globals,
        vapp(globals, function, bytes_value(source.as_bytes())),
    )
}

fn stage1_verdict(globals: &Globals, source: &str) -> bool {
    match &*apply_bytes(globals, "elab::verdict", source) {
        Val::PrimLit(PrimLit::U32(1)) => true,
        Val::PrimLit(PrimLit::U32(0)) => false,
        other => panic!("`elab::verdict` returned {other:?}"),
    }
}

fn stage1_error_code(globals: &Globals, source: &str) -> u32 {
    match &*apply_bytes(globals, "elab::verdict_code", source) {
        Val::PrimLit(PrimLit::U32(n)) => *n,
        other => panic!("`elab::verdict_code` returned {other:?}"),
    }
}

fn stage1_dump(globals: &Globals, source: &str) -> String {
    match &*apply_bytes(globals, "elab::dump_text", source) {
        Val::PrimLit(PrimLit::Str(bytes)) => String::from_utf8(bytes.to_vec()).unwrap(),
        other => panic!("`elab::dump_text` returned {other:?}"),
    }
}

fn stage0_globals(source: &str) -> Option<Globals> {
    let mut globals = new_globals().expect("prelude");
    let ast = neo::parser::parse_source(source).ok()?;
    elaborate_program(&mut globals, &ast).ok()?;
    Some(globals)
}

fn stage0_verdict(source: &str) -> bool {
    stage0_globals(source).is_some()
}

fn check_verdicts(name: &str, cases: &[(&str, &str)]) {
    let globals = load("stage1/driver.neo");
    let mut mismatches = Vec::new();
    for (case, source) in cases {
        let stage0 = stage0_verdict(source);
        let stage1 = stage1_verdict(&globals, source);
        if stage1 != stage0 {
            mismatches.push(format!(
                "verdict differs for `{name}/{case}`: stage0 = {stage0}, stage1 = {stage1} (code {})\nsource:\n{source}",
                stage1_error_code(&globals, source)
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n\n"));
}

#[test]
fn kernel_type_and_verdict_differential() {
    with_stack(|| {
        check_verdicts(
            "accept",
            &[
                ("identity", "fn id(x: U32): U32 { x }"),
                ("pi_app", "fn f(g: fn(U32) -> U32, x: U32): U32 { g(x) }"),
                (
                    "enum_match",
                    "enum Color { Red Green }\nfn f(c: Color): Nat { match c { Red => Zero Green => Succ(Zero) } }",
                ),
                (
                    "catch_all",
                    "enum Color { Red Green }\nfn f(c: Color): Nat { match c { _ => Zero } }",
                ),
                (
                    "catch_all_var",
                    "enum Color { Red Green }\nfn f(c: Color): Color { match c { x => x } }",
                ),
                (
                    "catch_all_tail",
                    "enum Color { Red Green }\nfn f(c: Color): Nat { match c { Red => Zero c => Succ(Zero) } }",
                ),
                (
                    "parameterized_data",
                    "enum Box[A: Type] { Mk(A) }\nfn f(b: Box[U32]): U32 { match b { Mk(x) => x } }",
                ),
                (
                    "nested_pattern",
                    "enum Wrap { W(U32) }\nenum Pair { P(Wrap, U32) }\nfn f(p: Pair): U32 { match p { P(W(x), y) => x + y } }",
                ),
                ("nat", "fn f(): Nat { 2 }"),
                ("bool", "fn f(): Bool { True }"),
                ("list", "fn f(): List[U32] { Cons(1u32, Nil) }"),
                (
                    "list_recursion",
                    "fn len(xs: List[U32]): Nat { match xs { Nil => Zero Cons(_, rest) => Succ(len(rest)) } }",
                ),
                ("u32_add", "fn f(): U32 { 1u32 + 2u32 }"),
                ("nat_add", "fn f(a: Nat, b: Nat): Nat { a + b }"),
                ("nat_lt", "fn f(a: Nat, b: Nat): Bool { a < b }"),
                ("nat_eq", "fn f(a: Nat, b: Nat): Bool { a == b }"),
                ("bool_eq", "fn f(a: Bool, b: Bool): Bool { a == b }"),
                ("unit_eq", "fn f(a: Unit, b: Unit): Bool { a == b }"),
                ("string_length", "fn f(): U32 { \"abc\".length() }"),
                ("bytes_get", "fn f(): U32 { b\"abc\".get(0u32) }"),
                ("io_pure", "fn f(): IO[U32] { IO::pure(1u32) }"),
                (
                    "io_bind",
                    "fn f(x: U32): IO[U32] { IO::bind(IO::pure(x), fn(y: U32) => IO::pure(y)) }",
                ),
                ("eq_refl", "fn f(x: U32): Eq[U32, U32] { Refl(x) }"),
                ("positivity_good", "enum Tree { Leaf Node(Tree, Tree) }"),
                (
                    "dependent_enum",
                    "enum Vec[A: Type, n: Nat] { Vnil : Vec[A, Zero] Vcons(m: Nat, x: A, xs: Vec[A, m]) : Vec[A, Succ(m)] }",
                ),
                (
                    "dependent_enum_fn",
                    "enum Vec[A: Type, n: Nat] { Vnil : Vec[A, Zero] Vcons(m: Nat, x: A, xs: Vec[A, m]) : Vec[A, Succ(m)] }\nfn head(v: Vec[U32, Succ(Zero)]): U32 { match v { Vcons(m, x, xs) => x } }",
                ),
                (
                    "dependent_result_index",
                    "enum Vec[A: Type, n: Nat] { Vnil : Vec[A, Zero] Vcons(m: Nat, x: A, xs: Vec[A, m]) : Vec[A, Succ(m)] }\nfn replicate(n: Nat): Vec[U32, n] { match n { Zero => Vnil Succ(k) => Vcons(k, 0u32, replicate(k)) } }",
                ),
            ],
        );
        check_verdicts(
            "reject",
            &[
                ("type_mismatch", "fn f(): U32 { True }"),
                ("unbound", "fn f(): U32 { nope }"),
                (
                    "ctor_arity",
                    "enum Pair { P(U32, U32) }\nfn f(): Pair { P(1u32) }",
                ),
                (
                    "non_exhaustive",
                    "enum Color { Red Green }\nfn f(c: Color): Nat { match c { Red => Zero } }",
                ),
                (
                    "ctor_field_type",
                    "enum Box { B(U32) }\nfn f(): Box { B(True) }",
                ),
                ("positivity", "enum Bad { Mk(fn(Bad) -> Nat) }"),
                ("termination_loop", "fn loop(n: Nat): Nat { loop(n) }"),
                ("termination_growth", "fn f(n: Nat): Nat { f(Succ(n)) }"),
                ("io_mismatch", "fn f(): IO[U32] { IO::pure(True) }"),
                ("unknown_type", "fn f(x: Nope): U32 { 0u32 }"),
                ("list_element", "fn f(): List[U32] { Cons(True, Nil) }"),
                ("app_arity", "fn f(x: U32): U32 { x }\nfn g(): U32 { f() }"),
                ("eq_mismatch", "fn f(): Eq[U32, U32] { Refl(True) }"),
                (
                    "eq_different_vars",
                    "fn f(x: U32, y: U32): Eq[U32, U32] { Refl(x) }",
                ),
            ],
        );
    });
}

#[test]
fn kernel_type_dump_differential() {
    with_stack(|| {
        let globals = load("stage1/driver.neo");
        let cases = [
            "fn f(x: U32): U32 { x }",
            "fn f(x: Bool): Nat { Zero }",
            "fn f(g: fn(U32) -> U32, x: U32): U32 { g(x) }",
            "fn f(xs: List[U32]): Nat { Zero }",
            "fn f(o: Option[U32]): U32 { 0u32 }",
            "fn f(r: Result[U32, Bool]): Bool { True }",
            "fn f(x: U32, y: Bool): U32 { x }",
        ];
        let mut mismatches = Vec::new();
        for source in cases {
            let stage0 = match stage0_globals(source) {
                None => {
                    mismatches.push(format!("stage0 rejected:\n{source}"));
                    continue;
                }
                Some(globals) => match globals.defs.get("f") {
                    Some(GlobalDef::Fn { ty, .. }) => {
                        format!("f = {}\n", neo::pretty::show_term(&globals, ty))
                    }
                    _ => {
                        mismatches.push(format!("stage0 did not define `f`:\n{source}"));
                        continue;
                    }
                },
            };
            let stage1 = stage1_dump(&globals, source);
            if stage1 != stage0 {
                mismatches.push(format!(
                    "type dump differs:\nsource:\n{source}\nstage0: {stage0:?}\nstage1: {stage1:?}"
                ));
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n\n"));
    });
}

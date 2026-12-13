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

fn check_verdicts(globals: &Globals, name: &str, expected: bool, cases: &[(&str, &str)]) {
    let mut mismatches = Vec::new();
    for (case, source) in cases {
        if neo::parser::parse_source(source).is_err() {
            mismatches.push(format!(
                "corpus source does not parse: `{name}/{case}`\n{source}"
            ));
            continue;
        }
        let stage0 = stage0_verdict(source);
        let stage1 = stage1_verdict(globals, source);
        if stage0 != expected {
            mismatches.push(format!(
                "stage0 verdict for `{name}/{case}` is {stage0}, expected {expected}\nsource:\n{source}"
            ));
        }
        if stage1 != stage0 {
            mismatches.push(format!(
                "verdict differs for `{name}/{case}`: stage0 = {stage0}, stage1 = {stage1} (code {})\nsource:\n{source}",
                stage1_error_code(globals, source)
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n\n"));
}

#[test]
fn kernel_type_and_verdict_differential() {
    with_stack(|| {
        let globals = load("stage1/driver.neo");
        check_verdicts(
            &globals,
            "accept",
            true,
            &[
                ("identity", "fn id(x: U32): U32 { x }"),
                ("pi_app", "fn f(g: fn(U32) -> U32, x: U32): U32 { g(x) }"),
                (
                    "qualified_ctor",
                    "enum Color {\n  Red\n  Green\n}\nfn f(c: Color): Nat {\n  match c {\n    Color::Red => Zero\n    Color::Green => Succ(Zero)\n  }\n}\nfn g(): Color {\n  Color::Red\n}",
                ),
                (
                    "enum_match",
                    "enum Color {\n  Red\n  Green\n}\nfn f(c: Color): Nat {\n  match c {\n    Red => Zero\n    Green => Succ(Zero)\n  }\n}",
                ),
                (
                    "catch_all",
                    "enum Color {\n  Red\n  Green\n}\nfn f(c: Color): Nat {\n  match c {\n    _ => Zero\n  }\n}",
                ),
                (
                    "catch_all_var",
                    "enum Color {\n  Red\n  Green\n}\nfn f(c: Color): Color {\n  match c {\n    x => x\n  }\n}",
                ),
                (
                    "parameterized_data",
                    "enum Box[A: Type] {\n  Mk(A)\n}\nfn f(b: Box[U32]): U32 {\n  match b {\n    Mk(x) => x\n  }\n}",
                ),
                (
                    "nested_pattern",
                    "enum Wrap {\n  W(U32)\n}\nenum Pair {\n  P(Wrap, U32)\n}\nfn f(p: Pair): U32 {\n  match p {\n    P(W(x), y) => x + y\n  }\n}",
                ),
                (
                    "nested_multi_ctor",
                    "enum Inner {\n  One\n  Two(U32)\n}\nenum Outer {\n  Mk(Inner, U32)\n}\nfn f(o: Outer): U32 {\n  match o {\n    Mk(One, z) => z\n    Mk(Two(y), z) => y + z\n  }\n}",
                ),
                (
                    "nested_multi_ctor_second_field",
                    "enum Inner {\n  One\n  Two(U32)\n}\nenum Outer {\n  Mk(U32, Inner)\n}\nfn f(o: Outer): U32 {\n  match o {\n    Mk(z, One) => z\n    Mk(z, Two(y)) => z + y\n  }\n}",
                ),
                (
                    "nested_list_surf",
                    "enum S {\n  A\n  B(U32)\n}\nfn p(xs: List[S]): U32 {\n  match xs {\n    Nil => 0u32\n    Cons(A, rest) => 1u32\n    Cons(B(n), rest) => n\n  }\n}",
                ),
                (
                    "module_qualified_ctors",
                    "mod m {\n  pub enum Surf {\n    SNil\n    SCons(Surf, Surf)\n  }\n  pub fn scons(head: Surf, tail: Surf): Surf {\n    SCons(head, tail)\n  }\n}\nfn f(): m::Surf {\n  m::scons(m::Surf::SNil, m::Surf::SNil)\n}",
                ),
                ("nat", "fn f(): Nat { 2 }"),
                ("bool", "fn f(): Bool { True }"),
                ("list", "fn f(): List[U32] { Cons(1u32, Nil) }"),
                (
                    "list_recursion",
                    "fn len(xs: List[U32]): Nat {\n  match xs {\n    Nil => Zero\n    Cons(_, rest) => Succ(len(rest))\n  }\n}",
                ),
                ("u32_add", "fn f(): U32 { 1u32 + 2u32 }"),
                ("nat_add", "fn f(a: Nat, b: Nat): Nat { a + b }"),
                ("nat_lt", "fn f(a: Nat, b: Nat): Bool { a < b }"),
                ("nat_eq", "fn f(a: Nat, b: Nat): Bool { a == b }"),
                ("bool_eq", "fn f(a: Bool, b: Bool): Bool { a == b }"),
                ("unit_eq", "fn f(a: Unit, b: Unit): Bool { a == b }"),
                ("string_length", "fn f(): U32 { \"abc\".length() }"),
                ("bytes_get", "fn f(): U32 { b\"abc\".get(0u32) }"),
                (
                    "struct_tuple",
                    "struct Pair(x: U32, y: U32)\nfn f(p: Pair): U32 {\n  match p {\n    Pair(a, b) => a + b\n  }\n}",
                ),
                (
                    "struct_record",
                    "struct Point { x: U32, y: U32 }\nfn f(p: Point): U32 {\n  match p {\n    Point(a, b) => a + b\n  }\n}",
                ),
                (
                    "struct_construct",
                    "struct Point { x: U32, y: U32 }\nfn f(): Point {\n  Point(1u32, 2u32)\n}",
                ),
                (
                    "struct_parameterized",
                    "struct Box[T: Type](value: T)\nfn f(b: Box[U32]): U32 {\n  match b {\n    Box(x) => x\n  }\n}",
                ),
                (
                    "struct_projection",
                    "struct Pair(x: U32, y: U32)\nfn f(p: Pair): U32 {\n  p.1\n}",
                ),
                (
                    "struct_projection_sum",
                    "struct Pair(x: U32, y: U32)\nfn f(p: Pair): U32 {\n  p.0 + p.1\n}",
                ),
                (
                    "struct_record_literal",
                    "struct Point { x: U32, y: U32 }\nfn f(): Point {\n  Point { x: 1u32, y: 2u32 }\n}",
                ),
                (
                    "struct_record_literal_reordered",
                    "struct Point { x: U32, y: U32 }\nfn f(): Point {\n  Point { y: 2u32, x: 1u32 }\n}",
                ),
                (
                    "struct_record_literal_nested",
                    "struct Inner { a: U32 }\nstruct Outer { i: Inner, b: U32 }\nfn f(): Outer {\n  Outer { b: 1u32, i: Inner { a: 2u32 } }\n}",
                ),
                (
                    "struct_named_read",
                    "struct Point { x: U32, y: U32 }\nfn f(p: Point): U32 {\n  p.x + p.y\n}",
                ),
                (
                    "struct_named_read_nested",
                    "struct Inner { a: U32 }\nstruct Outer { i: Inner, b: U32 }\nfn f(o: Outer): U32 {\n  o.i.a + o.b\n}",
                ),
                (
                    "struct_generic_named_read",
                    "struct Box[T: Type] { value: T }\nfn f(b: Box[U32]): U32 {\n  b.value\n}",
                ),
                ("io_pure", "fn f(): IO[U32] { IO::pure(1u32) }"),
                (
                    "io_bind",
                    "fn f(x: U32): IO[U32] {\n  IO::bind(IO::pure(x), fn(y: U32) => IO::pure(y))\n}",
                ),
                (
                    "positivity_good",
                    "enum Tree {\n  Leaf\n  Node(Tree, Tree)\n}",
                ),
                (
                    "dependent_enum",
                    "enum IxVec[A: Type, n: Nat] {\n  Vnil : IxVec[A, Zero]\n  Vcons(m: Nat, x: A, xs: IxVec[A, m]) : IxVec[A, Succ(m)]\n}",
                ),
                (
                    "dependent_enum_fn",
                    "enum IxVec[A: Type, n: Nat] {\n  Vnil : IxVec[A, Zero]\n  Vcons(m: Nat, x: A, xs: IxVec[A, m]) : IxVec[A, Succ(m)]\n}\nfn head(v: IxVec[U32, Succ(Zero)]): U32 {\n  match v {\n    Vcons(m, x, xs) => x\n  }\n}",
                ),
                ("type_alias", "type Alias = U32\nfn f(x: Alias): U32 { x }"),
                (
                    "type_alias_forward",
                    "struct P { x: Alias }\ntype Alias = U32\nfn f(p: P): U32 { p.x }",
                ),
                (
                    "type_alias_parameterized",
                    "type Id[T: Type] = T\nfn f(x: Id[U32]): U32 { x }",
                ),
                (
                    "type_alias_chain",
                    "type A = U32\ntype B = A\nfn f(x: B): U32 { x }",
                ),
                (
                    "type_alias_argument",
                    "type Id[T: Type] = T\ntype X = Id[U32]\nfn f(x: X): U32 { x }",
                ),
                (
                    "type_alias_struct",
                    "struct S { x: U32 }\ntype A = S\nfn f(a: A): U32 { a.x }",
                ),
                (
                    "type_alias_enum_ctor",
                    "enum E {\n  C\n}\ntype A = E\nfn f(): A { E::C }",
                ),
                ("type_alias_sort", "type A = Type\nfn f(x: A): U32 { 0u32 }"),
                (
                    "type_alias_fn_type",
                    "type F = fn(U32) -> U32\nfn f(g: F): U32 { g(1u32) }",
                ),
                (
                    "type_alias_forward_body",
                    "type A = B\ntype B = U32\nfn f(x: A): U32 { x }",
                ),
                (
                    "type_alias_nat",
                    "type V[n: Nat] = IxVec[U32, n]\nenum IxVec[A: Type, n: Nat] {\n  Vnil : IxVec[A, Zero]\n  Vcons(m: Nat, x: A, xs: IxVec[A, m]) : IxVec[A, Succ(m)]\n}\nfn f(v: V[Zero]): IxVec[U32, Zero] { v }",
                ),
                (
                    "type_alias_module",
                    "mod m {\n  pub type List = U32\n  pub fn g(x: List): U32 { x }\n}\nfn f(): U32 { 0u32 }",
                ),
                (
                    "type_alias_module_primitive",
                    "mod m {\n  pub type U32 = Bool\n}\nfn f(x: m::U32): U32 { 0u32 }",
                ),
                (
                    "type_alias_module_primitive_local",
                    "mod m {\n  pub type U32 = Bool\n  pub fn g(x: U32): Bool { x }\n}\nfn f(): U32 { 0u32 }",
                ),
                ("type_alias_eq", "type Eq = U32\nfn f(x: Eq): U32 { x }"),
            ],
        );
        check_verdicts(
            &globals,
            "reject",
            false,
            &[
                ("type_mismatch", "fn f(): U32 { True }"),
                ("unbound", "fn f(): U32 { nope }"),
                (
                    "ctor_arity",
                    "enum Pair {\n  P(U32, U32)\n}\nfn f(): Pair { P(1u32) }",
                ),
                (
                    "catch_all_tail",
                    "enum Color {\n  Red\n  Green\n}\nfn f(c: Color): Nat {\n  match c {\n    Red => Zero\n    other => Succ(Zero)\n  }\n}",
                ),
                (
                    "non_exhaustive",
                    "enum Color {\n  Red\n  Green\n}\nfn f(c: Color): Nat {\n  match c {\n    Red => Zero\n  }\n}",
                ),
                (
                    "ctor_field_type",
                    "enum Box {\n  B(U32)\n}\nfn f(): Box { B(True) }",
                ),
                ("positivity", "enum Bad {\n  Mk(fn(Bad) -> Nat)\n}"),
                ("termination_loop", "fn loop(n: Nat): Nat { loop(n) }"),
                ("termination_growth", "fn f(n: Nat): Nat { f(Succ(n)) }"),
                ("io_mismatch", "fn f(): IO[U32] { IO::pure(True) }"),
                ("unknown_type", "fn f(x: Nope): U32 { 0u32 }"),
                ("list_element", "fn f(): List[U32] { Cons(True, Nil) }"),
                ("app_arity", "fn f(x: U32): U32 { x }\nfn g(): U32 { f() }"),
                (
                    "struct_unknown_field",
                    "struct Point { x: U32, y: U32 }\nfn f(p: Point): U32 {\n  p.z\n}",
                ),
                (
                    "recursive_type_alias",
                    "type Loop = Loop\nfn f(): U32 { 0u32 }",
                ),
                (
                    "type_alias_impl_target",
                    "type A = U32\nimpl A {\n  pub fn f(self: A): U32 { 1u32 }\n}\nfn f(): U32 { 0u32 }",
                ),
                ("alias_unknown_body", "type A = Nope\nfn f(): U32 { 0u32 }"),
                ("clone_removed", "fn f(x: U32): U32 { x.clone() }"),
                (
                    "alias_non_type_body",
                    "type A = 42u32\nfn f(): U32 { 0u32 }",
                ),
                (
                    "alias_param_forward",
                    "type A[T: B] = T\ntype B = U32\nfn f(): U32 { 0u32 }",
                ),
                (
                    "alias_prelude_shadow",
                    "type List = U32\nfn f(): U32 { 0u32 }",
                ),
                (
                    "alias_binop_shadow",
                    "type nat_add = U32\nfn f(): U32 { 0u32 }",
                ),
                ("alias_vec_shadow", "type Vec = U32\nfn f(): U32 { 0u32 }"),
                (
                    "alias_primitive_ignored",
                    "type String = U32\nfn f(x: String): U32 { x }",
                ),
            ],
        );
    });
}

#[test]
fn index_assignment_verdict_differential() {
    with_stack(|| {
        let globals = load("stage1/driver.neo");
        check_verdicts(
            &globals,
            "index_accept",
            true,
            &[
                (
                    "read_vec",
                    "fn f(xs: List[U32]): U32 {\n  let a = xs.to_vec()\n  a[0u32]\n}",
                ),
                (
                    "read_vec_var",
                    "fn f(xs: List[U32]): U32 {\n  let a = xs.to_vec()\n  let i = 1u32\n  a[i]\n}",
                ),
                (
                    "assign_vec",
                    "fn f(xs: List[U32]): U32 {\n  let mut a = xs.to_vec()\n  a[0u32] = 1u32\n  a[0u32]\n}",
                ),
                (
                    "assign_unit_stmt",
                    "fn f(xs: List[U32]): U32 {\n  let mut a = xs.to_vec()\n  let u = a[0u32] = 1u32\n  a[0u32]\n}",
                ),
                (
                    "assign_field",
                    "struct P {\n  x: U32,\n  y: U32,\n}\nfn f(): U32 {\n  let mut p = P { x: 1u32, y: 2u32 }\n  p.x = 9u32\n  p.x\n}",
                ),
                (
                    "assign_proj",
                    "struct P {\n  x: U32,\n  y: U32,\n}\nfn f(): U32 {\n  let mut p = P { x: 1u32, y: 2u32 }\n  p.0 = 9u32\n  p.0\n}",
                ),
                (
                    "assign_nested_field",
                    "struct Inner {\n  v: U32,\n}\nstruct Outer {\n  inner: Inner,\n}\nfn f(): U32 {\n  let mut o = Outer { inner: Inner { v: 1u32 } }\n  o.inner.v = 4u32\n  o.inner.v\n}",
                ),
                (
                    "assign_inout_param",
                    "struct P {\n  x: U32,\n}\nfn g(p: &mut P): U32 {\n  p.x = 1u32\n  p.x\n}\nfn f(): U32 {\n  0u32\n}",
                ),
                (
                    "assign_array",
                    "fn f(xs: List[U32]): U32 {\n  match xs.to_vec().to_array() {\n    APair(n, a) => {\n      let mut b = a\n      b[0u32] = 1u32\n      b.length()\n    }\n  }\n}",
                ),
                (
                    "read_inout_vec",
                    "fn g(a: &mut Vec[U32]): U32 {\n  a[0u32]\n}\nfn f(): U32 {\n  0u32\n}",
                ),
                (
                    "read_linear_element_field",
                    "struct P {\n  x: U32,\n}\nfn f(vs: Vec[P]): U32 {\n  vs[0u32].x\n}",
                ),
                (
                    "assign_index_field",
                    "struct P {\n  x: U32,\n}\nfn f(vs: &mut Vec[P]): U32 {\n  vs[0u32].x = 1u32\n  vs[0u32].x\n}\nfn g(): U32 {\n  0u32\n}",
                ),
            ],
        );
        check_verdicts(
            &globals,
            "index_reject",
            false,
            &[
                (
                    "assign_immutable",
                    "fn f(xs: List[U32]): U32 {\n  let a = xs.to_vec()\n  a[0u32] = 1u32\n  a[0u32]\n}",
                ),
                (
                    "assign_field_immutable",
                    "struct P {\n  x: U32,\n  y: U32,\n}\nfn f(): U32 {\n  let p = P { x: 1u32, y: 2u32 }\n  p.x = 9u32\n  p.x\n}",
                ),
                (
                    "assign_borrowed_param",
                    "fn g(a: &Vec[U32]): U32 {\n  a[0u32] = 1u32\n  a[0u32]\n}\nfn f(): U32 {\n  0u32\n}",
                ),
                (
                    "index_wrong_type",
                    "fn f(xs: List[U32]): U32 {\n  let a = xs.to_vec()\n  a[True]\n}",
                ),
                ("index_non_vec", "fn f(x: U32): U32 {\n  x[0u32]\n}"),
                (
                    "assign_non_vec",
                    "fn f(x: U32): U32 {\n  let mut y = x\n  y[0u32] = 1u32\n  0u32\n}",
                ),
                (
                    "move_linear_element",
                    "struct P {\n  x: U32,\n}\nfn f(vs: Vec[P]): U32 {\n  let p = vs[0u32]\n  p.x\n}",
                ),
                (
                    "move_linear_element_borrow",
                    "struct P {\n  x: U32,\n}\nfn g(vs: &Vec[P]): U32 {\n  let p = vs[0u32]\n  p.x\n}\nfn f(): U32 {\n  0u32\n}",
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

#[test]
fn ownership_verdict_differential() {
    with_stack(|| {
        let globals = load("stage1/driver.neo");
        check_verdicts(
            &globals,
            "ownership_accept",
            true,
            &[
                (
                    "move_once",
                    "struct P { x: U32 }\nfn f(p: P): U32 {\n  let q = p\n  q.x\n}",
                ),
                (
                    "borrow_reuse",
                    "struct P { x: U32 }\nfn g(p: &P): U32 {\n  p.x\n}\nfn f(p: P): U32 {\n  g(p) + g(p)\n}",
                ),
                (
                    "field_reuse",
                    "struct P { x: U32 }\nfn f(p: P): U32 {\n  p.x + p.x\n}",
                ),
                (
                    "enum_reuse",
                    "enum E {\n  A\n  B\n}\nfn f(e: E): E {\n  let x = e\n  x\n}",
                ),
                (
                    "prelude_bool_not",
                    "use bool_not\nfn f(): Bool {\n  bool_not(True)\n}",
                ),
                (
                    "prelude_nat_cmp",
                    "use nat_cmp\nfn f(): Ordering {\n  nat_cmp(1, 2)\n}",
                ),
                (
                    "prelude_nat_max",
                    "use nat_max\nfn f(): Nat {\n  nat_max(1, 2)\n}",
                ),
                (
                    "mut_receiver",
                    "fn g(x: &mut U32): U32 {\n  x\n}\nfn f(): U32 {\n  let mut n = 1u32\n  g(n)\n}",
                ),
                (
                    "overlap_distinct",
                    "fn g(a: &mut U32, b: U32): U32 {\n  a + b\n}\nfn f(): U32 {\n  let mut n = 1u32\n  let m = 2u32\n  g(n, m)\n}",
                ),
                (
                    "overlap_atoms",
                    "fn g(a: U32, b: U32): U32 {\n  a + b\n}\nfn f(): U32 {\n  let n = 1u32\n  g(n, n)\n}",
                ),
                (
                    "field_from_temporary",
                    "struct Q { x: U32 }\nstruct P { q: Q }\nfn make(): P {\n  P { q: Q { x: 1u32 } }\n}\nfn f(): Q {\n  make().q\n}",
                ),
                (
                    "field_from_owned_return",
                    "struct Q { x: U32 }\nstruct P { q: Q }\nfn f(): Q {\n  let p = P { q: Q { x: 1u32 } }\n  p.q\n}",
                ),
                (
                    "nonlinear_field_borrow",
                    "struct P { x: U32 }\nfn f(p: &P): U32 {\n  p.x\n}",
                ),
                (
                    "mutable_push",
                    "fn f(): U32 {\n  let xs: List[U32] = Cons(1u32, Nil)\n  let mut a = xs.to_vec()\n  let u = a.push(2u32)\n  a.length()\n}",
                ),
            ],
        );
        check_verdicts(
            &globals,
            "ownership_reject",
            false,
            &[
                (
                    "use_after_move",
                    "struct P { x: U32 }\nfn f(p: P): U32 {\n  let q = p\n  p.x\n}",
                ),
                (
                    "use_after_move_call",
                    "struct P { x: U32 }\nfn g(p: P): U32 {\n  p.x\n}\nfn f(p: P): U32 {\n  let a = g(p)\n  g(p)\n}",
                ),
                (
                    "move_out_of_borrow",
                    "struct P { x: U32 }\nfn f(p: &P): P {\n  p\n}",
                ),
                (
                    "move_out_of_borrow_let",
                    "struct P { x: U32 }\nfn f(p: &P): P {\n  let q = p\n  q\n}",
                ),
                (
                    "match_borrowed_struct",
                    "struct P { x: U32 }\nfn f(p: &P): U32 {\n  match p {\n    _ => 0u32\n  }\n}",
                ),
                (
                    "immutable_inout_arg",
                    "struct P { x: U32 }\nfn g(p: &mut P): U32 {\n  p.x\n}\nfn f(p: P): U32 {\n  g(p)\n}",
                ),
                (
                    "borrow_expression",
                    "struct P { x: U32 }\nfn f(p: P): U32 {\n  let r = &p\n  r.x\n}",
                ),
                (
                    "borrow_call_arg",
                    "fn g(x: &U32): U32 {\n  x\n}\nfn f(): U32 {\n  let n = 1u32\n  g(&n)\n}",
                ),
                (
                    "overlap_unique_owned",
                    "fn g(a: &mut U32, b: U32): U32 {\n  a + b\n}\nfn f(): U32 {\n  let mut n = 1u32\n  g(n, n)\n}",
                ),
                (
                    "overlap_unique_unique",
                    "fn g(a: &mut U32, b: &mut U32): U32 {\n  a + b\n}\nfn f(): U32 {\n  let mut n = 1u32\n  g(n, n)\n}",
                ),
                (
                    "overlap_shared_unique",
                    "fn g(a: &U32, b: &mut U32): U32 {\n  a + b\n}\nfn f(): U32 {\n  let mut n = 1u32\n  g(n, n)\n}",
                ),
                (
                    "duplicate_function",
                    "fn f(): U32 {\n  1u32\n}\nfn f(): U32 {\n  2u32\n}",
                ),
                (
                    "unknown_field",
                    "struct P { x: U32 }\nfn f(p: P): U32 {\n  p.y\n}",
                ),
                (
                    "no_option_is_some",
                    "fn f(o: Option[U32]): Bool {\n  o.is_some()\n}",
                ),
                (
                    "no_result_is_ok",
                    "fn f(r: Result[U32, U32]): Bool {\n  r.is_ok()\n}",
                ),
                (
                    "field_move_from_place",
                    "struct Q { x: U32 }\nstruct P { q: Q }\nfn f(): U32 {\n  let p = P { q: Q { x: 1u32 } }\n  let q = p.q\n  q.x\n}",
                ),
                (
                    "field_move_from_borrow",
                    "struct Q { x: U32 }\nstruct P { q: Q }\nfn take(p: &P): Q {\n  p.q\n}",
                ),
                (
                    "immutable_push",
                    "fn f(): U32 {\n  let xs: List[U32] = Cons(1u32, Nil)\n  let a = xs.to_vec()\n  let u = a.push(2u32)\n  a.length()\n}",
                ),
            ],
        );
    });
}

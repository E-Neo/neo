#![cfg(not(target_family = "wasm"))]

use neo::core::PrimLit;
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::error::Error;
use neo::eval::{eval, force};
use neo::parser::parse_source;
use neo::prelude::new_globals;
use neo::value::{V, Val};

fn elaborate(src: &str) -> Globals {
    let mut globals = new_globals().expect("prelude");
    let ast = parse_source(src).expect("parse");
    elaborate_program(&mut globals, &ast).expect("elaborate");
    globals
}

fn rejection(src: &str) -> Error {
    let mut globals = new_globals().expect("prelude");
    match parse_source(src) {
        Err(e) => e,
        Ok(ast) => elaborate_program(&mut globals, &ast).unwrap_err(),
    }
}

fn assert_rejected(src: &str, needle: &str) {
    let err = rejection(src);
    assert!(
        err.message.contains(needle),
        "expected error containing {:?}, got {:?}",
        needle,
        err.message
    );
}

fn main_value(globals: &Globals) -> V {
    let mut current = force(
        globals,
        eval(globals, &Vec::new(), &neo::core::const_("main")),
    );
    loop {
        let name = match &*current {
            Val::Glob(name) => name.clone(),
            _ => return current,
        };
        let next = force(globals, current);
        if matches!(&*next, Val::Glob(n) if *n == name) {
            return next;
        }
        current = next;
    }
}

fn as_nat(globals: &Globals, v: &V) -> u64 {
    let info = globals.get_enum("Nat").unwrap();
    let zero = info.ctors.iter().position(|c| c.name == "Zero").unwrap();
    let succ = info.ctors.iter().position(|c| c.name == "Succ").unwrap();
    fn go(v: &V, zero: usize, succ: usize) -> u64 {
        match &**v {
            Val::Ctor(name, i, _) if name == "Nat" && *i == zero => 0,
            Val::Ctor(name, i, args) if name == "Nat" && *i == succ => 1 + go(&args[0], zero, succ),
            other => panic!("not a nat: {other:?}"),
        }
    }
    go(v, zero, succ)
}

fn nat_main(body: &str) -> u64 {
    let globals = elaborate(&format!("fn main(): Nat {{\n{body}\n}}"));
    as_nat(&globals, &main_value(&globals))
}

fn u32_main(body: &str) -> u32 {
    let globals = elaborate(&format!("fn main(): U32 {{\n{body}\n}}"));
    match &*main_value(&globals) {
        Val::PrimLit(PrimLit::U32(n)) => *n,
        other => panic!("`main` did not evaluate to a u32 literal: {other:?}"),
    }
}

fn bool_main(body: &str) -> bool {
    let globals = elaborate(&format!("fn main(): Bool {{\n{body}\n}}"));
    match &*main_value(&globals) {
        Val::Ctor(name, index, _) if name == "Bool" => *index == 1,
        other => panic!("`main` did not evaluate to a bool: {other:?}"),
    }
}

#[test]
fn let_bindings() {
    assert_eq!(nat_main("let a: Nat = 2\n  let b = Zero\n  a + b"), 2);
    assert_eq!(u32_main("let a = 3u32\n  a"), 3);
    assert_rejected(
        "fn main(): Nat {\n  let x = 1\n  x\n}",
        "cannot infer the type of this numeral",
    );
}

#[test]
fn let_bindings_shadow() {
    assert_eq!(nat_main("let a: Nat = 2\n  let a: Nat = a + 1\n  a"), 3);
    elaborate("fn main(): Nat {\n  let p: (Zero = Zero) = Refl\n  0\n}");
}

#[test]
fn numerals_follow_the_expected_type() {
    assert_eq!(u32_main("42"), 42);
    assert_eq!(nat_main("42"), 42);
    assert_eq!(u32_main("1 + 2"), 3);
    assert_rejected(
        "fn main(): Nat { 1u32 }",
        "literal suffix `u32` conflicts with expected type `Nat`",
    );
    assert_rejected("fn main(): Bool { 1 }", "numeric literal cannot have type");
    assert_rejected("fn main(): Nat { 1000001 }", "too large");
}

#[test]
fn equality_split() {
    elaborate("fn refl_zero(): Zero = Zero {\n  Refl\n}");
    assert!(bool_main("(1 : Nat) == 1"));
    assert!(bool_main("(1 : Nat) != 2"));
    assert!(bool_main("Bool::True != Bool::False"));
    assert!(bool_main("\"a\" != \"b\""));
    assert!(bool_main("Unit::Unit == Unit::Unit"));
    assert_rejected(
        "fn main(): Bool { 1 == 1 }",
        "cannot infer the operand type",
    );
    assert_rejected("fn main(): Nat { Zero == Zero }", "type mismatch");
    assert_rejected(
        "fn f(x: List[Nat]): Bool { x == x }",
        "boolean equality is not defined",
    );
}

#[test]
fn precedence_and_association() {
    assert_eq!(nat_main("(2 : Nat) + 3 * 4"), 14);
    assert_eq!(nat_main("((2 : Nat) + 3) * 4"), 20);
    assert_eq!(nat_main("(1 : Nat) << 2 + 1"), 8);
    assert_eq!(nat_main("(1 : Nat) | 2 & 3"), 3);
    assert_rejected(
        "fn main(): Bool { 1u32 < 2u32 < 3u32 }",
        "comparison operators are not associative",
    );
}

#[test]
fn nat_operator_semantics() {
    assert_eq!(nat_main("(5 : Nat) - 8"), 0);
    assert_eq!(nat_main("(7 : Nat) / 2"), 3);
    assert_eq!(nat_main("(7 : Nat) % 2"), 1);
    assert_eq!(nat_main("(7 : Nat) / 0"), 0);
    assert_eq!(nat_main("(12 : Nat) & 10"), 8);
    assert_eq!(nat_main("(12 : Nat) | 10"), 14);
    assert_eq!(nat_main("(12 : Nat) ^ 10"), 6);
    assert_eq!(nat_main("(1 : Nat) << 4"), 16);
    assert_eq!(nat_main("(32 : Nat) >> 3"), 4);
    assert!(bool_main("(1 : Nat) < 2"));
    assert!(bool_main("(2 : Nat) <= 2"));
    assert!(bool_main("(3 : Nat) > 2"));
    assert!(bool_main("(2 : Nat) >= 2"));
}

#[test]
fn u32_operator_semantics() {
    assert_eq!(u32_main("5 - 8"), 5u32.wrapping_sub(8));
    assert_eq!(u32_main("7 / 0"), 0);
    assert_eq!(u32_main("1 << 32"), 1);
    assert_eq!(u32_main("(12 & 10) + (12 | 10) + (12 ^ 10)"), 8 + 14 + 6);
    assert!(bool_main("1u32 < 2u32"));
    assert!(bool_main("2u32 <= 2u32"));
    assert!(bool_main("3u32 > 2u32"));
    assert!(bool_main("2u32 >= 2u32"));
}

#[test]
fn operators_use_the_operand_type() {
    assert_eq!(nat_main("1 + 2"), 3);
    assert_eq!(u32_main("1 + 2"), 3);
    assert_eq!(u32_main("1u32 + 2"), 3);
    assert_eq!(u32_main("1 + 2u32"), 3);
    assert_eq!(nat_main("let n: Nat = 1\n  n + 2"), 3);
    assert_eq!(u32_main("let n: U32 = 1\n  n + 2"), 3);
    assert_rejected(
        "fn main(): Nat {\n  let x = 1 + 2\n  x\n}",
        "cannot infer the numeric type",
    );
}

#[test]
fn ascription_directs_numerals() {
    assert_eq!(nat_main("(5 : Nat)"), 5);
    assert_eq!(u32_main("(5 : U32)"), 5);
    assert_rejected("fn main(): Nat { (5 : U32) }", "type mismatch");
}

#[test]
fn boolean_equality_is_typed_by_the_operands() {
    assert!(bool_main("(1 : Nat) == 1"));
    assert!(bool_main("1u32 == 1"));
    assert!(bool_main("Bool::True == Bool::True"));
    assert!(bool_main("\"abc\" == \"abc\""));
    assert!(bool_main("Unit::Unit == Unit::Unit"));
}

#[test]
fn tuples_project_bind_and_match() {
    let globals = elaborate(
        r#"
fn main(): U32 {
  let p: (U32, U32, U32) = (1u32, 2u32, 3u32)
  let q = (p.2, p.0)
  match q {
    (a, b) => match (a, b) {
      (x, y) => x * 100u32 + y
    }
  }
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 301),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn structs_construct_read_and_match() {
    let globals = elaborate(
        r#"
struct Point { x: U32, y: U32 }
struct Pair(x: U32, y: U32)

fn swap(p: Point): Point {
  Point { y: p.y, x: p.x }
}

fn main(): U32 {
  let p = Point { x: 1u32, y: 2u32 }
  let q: Pair = Pair(3u32, 4u32)
  let s = swap(p)
  match s {
    Point(a, b) => a * 1000u32 + b * 100u32 + q.0 * 10u32 + q.1
  }
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 1234),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn a_record_literal_rejects_bad_fields() {
    let decl = "struct Point { x: U32, y: U32 }\n";
    assert_rejected(
        &format!("{decl}fn main(): U32 {{ Point {{ z: 1u32, y: 2u32 }}.x }}"),
        "has no field `z`",
    );
    assert_rejected(
        &format!("{decl}fn main(): U32 {{ Point {{ x: 1u32, x: 2u32 }}.x }}"),
        "is given twice",
    );
    assert_rejected(
        &format!("{decl}fn main(): U32 {{ Point {{ x: 1u32 }}.x }}"),
        "missing field `y`",
    );
    assert_rejected(
        &format!("{decl}fn main(): U32 {{ Point {{ x: 1u32, y: 2u32 }}.z }}"),
        "`Point` has no field `z`",
    );
}

#[test]
fn struct_field_reads_require_a_struct() {
    assert_rejected("fn main(): U32 { (1u32, 2u32).x }", "no field `x`");
}

#[test]
fn a_tuple_pattern_must_match_the_arity() {
    assert_rejected(
        r#"
fn main(): U32 {
  match (1u32, 2u32) {
    (a, b, c) => a
  }
}
"#,
        "component(s), but the value has",
    );
}

#[test]
fn a_constructor_pattern_requires_an_enum() {
    assert_rejected(
        r#"
fn main(): U32 {
  match (1u32, 2u32) {
    Some(x) => x
    None => 0u32
  }
}
"#,
        "constructor pattern requires an enum value",
    );
}

#[test]
fn struct_fields_mutate_in_place() {
    let globals = elaborate(
        r#"
struct Point { x: U32, y: U32 }

fn main(): U32 {
  let mut p = Point { x: 1u32, y: 2u32 }
  p.x = p.x + 40u32
  p.y = p.y * 3u32
  p.x * 100u32 + p.y
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 4106),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn nested_struct_fields_mutate_in_place() {
    let globals = elaborate(
        r#"
struct Inner { value: U32 }
struct Outer { inner: Inner, tag: U32 }

fn main(): U32 {
  let mut o = Outer { inner: Inner { value: 1u32 }, tag: 2u32 }
  o.inner.value = o.inner.value + 40u32
  o.tag = o.inner.value + o.tag
  o.inner.value * 100u32 + o.tag
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 4143),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn tuple_struct_fields_mutate_by_position() {
    let globals = elaborate(
        r#"
struct Pair(x: U32, y: U32)

fn main(): U32 {
  let mut p: Pair = Pair(3u32, 4u32)
  p.0 = p.0 * 10u32
  p.1 = p.1 + 1u32
  p.0 * 100u32 + p.1
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 3005),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn struct_field_mutation_requires_a_mutable_place() {
    assert_rejected(
        r#"
struct Point { x: U32, y: U32 }
fn main(): U32 {
  let p = Point { x: 1u32, y: 2u32 }
  p.x = 2u32
  p.x
}
"#,
        "cannot assign through an immutable place",
    );
}

#[test]
fn clone_copies_a_struct_deeply() {
    let globals = elaborate(
        r#"
struct Point { x: U32, y: U32 }

fn main(): U32 {
  let p = Point { x: 1u32, y: 2u32 }
  let q = p.clone()
  let mut r = q
  r.x = 9u32
  p.x * 100u32 + r.x
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 109),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn clone_copies_a_vector_deeply() {
    let globals = elaborate(
        r#"
fn main(): U32 {
  let xs: List[U32] = Cons(1u32, Cons(2u32, Nil))
  let v = xs.to_vec()
  let w = v.clone()
  let mut m = w
  m[0u32] = 7u32
  v[0u32] * 10u32 + m[0u32]
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 17),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn clone_rejects_a_generic_type() {
    assert_rejected(
        r#"
fn dup[T: Type](x: T): T {
  x.clone()
}

fn main(): U32 {
  dup(1u32)
}
"#,
        "is not cloneable",
    );
}

#[test]
fn clone_copies_an_array_deeply() {
    let globals = elaborate(
        r#"
fn main(): U32 {
  let xs: List[U32] = Cons(1u32, Cons(2u32, Nil))
  match xs.to_vec().to_array() {
    APair(n, a) => {
      let b = a.clone()
      let mut c = b
      c[0u32] = 7u32
      a[0u32] * 10u32 + c[0u32]
    }
  }
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 17),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn a_struct_field_can_be_indexed() {
    let globals = elaborate(
        r#"
struct Bag[T: Type] { items: Vec[T] }

fn main(): U32 {
  let xs: List[U32] = Cons(1u32, Cons(2u32, Nil))
  let b: Bag[U32] = Bag { items: xs.to_vec() }
  let mut d = b.clone()
  d.items[0u32] = 7u32
  b.items[0u32] * 10u32 + d.items[0u32]
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 17),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn type_aliases_unfold() {
    let globals = elaborate(
        r#"
type Pair[T: Type] = (T, T)
type PairU32 = Pair[U32]

fn sum(p: PairU32): U32 {
  p.0 + p.1
}

fn main(): U32 {
  let p: Pair[U32] = (20u32, 22u32)
  sum(p)
}
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 42),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn type_aliases_name_structs_and_enums() {
    let globals = elaborate(
        r#"
struct P { x: Alias }
type Alias = U32

fn main(): U32 {
  let p = P { x: 4u32 }
  let o: Choice = Some(3u32)
  let extra = match o {
    Some(v) => v
    None => 0u32
  }
  p.x * 10u32 + extra
}

type Choice = Option[U32]
"#,
    );
    let value = main_value(&globals);
    match &*value {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 43),
        other => panic!("expected u32, got {:?}", other),
    }
}

#[test]
fn a_recursive_type_alias_is_rejected() {
    assert_rejected(
        r#"
type Loop = Loop
fn main(): U32 { 0u32 }
"#,
        "unknown name `Loop`",
    );
}

#[test]
fn a_type_alias_cannot_be_an_impl_target() {
    assert_rejected(
        r#"
type A = U32
impl A {
  pub fn f(self: A): U32 { 1u32 }
}
fn main(): U32 { 0u32 }
"#,
        "is not an enum or primitive type",
    );
}

#[test]
fn a_place_cannot_be_moved_twice_in_one_call() {
    assert_rejected(
        r#"
struct Point { x: U32, y: U32 }
fn add(a: Point, b: Point): U32 { a.x + b.x }
fn main(): U32 {
  let p = Point { x: 1u32, y: 2u32 }
  add(p, p)
}
"#,
        "cannot move a place that another argument also uses",
    );
}

#[test]
fn a_borrowed_struct_cannot_be_matched_by_value() {
    assert_rejected(
        r#"
struct Point { x: U32, y: U32 }
struct Holder { p: Point }

fn steal(h: &Holder): Point {
  match h {
    Holder(p) => p
  }
}

fn main(): U32 {
  let h = Holder { p: Point { x: 1u32, y: 2u32 } }
  let q = steal(h)
  q.x
}
"#,
        "cannot match a borrowed struct by value",
    );
}

#[test]
fn a_moved_struct_cannot_be_reused() {
    assert_rejected(
        r#"
struct Point { x: U32, y: U32 }
fn main(): U32 {
  let p = Point { x: 1u32, y: 2u32 }
  let mut q = p
  q.x = 9u32
  p.x
}
"#,
        "`p` was moved",
    );
}

#[test]
fn a_struct_field_cannot_be_moved_out_of_a_place() {
    assert_rejected(
        r#"
struct Point { x: U32, y: U32 }
struct Holder { point: Point }
fn main(): U32 {
  let h = Holder { point: Point { x: 1u32, y: 2u32 } }
  let p = h.point
  p.x
}
"#,
        "cannot move an aggregate out of a place",
    );
}

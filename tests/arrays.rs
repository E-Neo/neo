//! Contiguous `Array[T]` primitive: type formation and O(1) length/index.

use std::cell::RefCell;
use std::rc::Rc;

use neo::core::{PrimLit, PrimTy};
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::{force, vapp};
use neo::parser::parse_source;
use neo::prelude::new_globals;
use neo::value::{V, Val, vctor, vprimlit, vprimty};

fn define(src: &str) -> Globals {
    let mut globals = new_globals().expect("prelude");
    let ast = parse_source(src).expect("parse");
    elaborate_program(&mut globals, &ast).expect("elaborate");
    globals
}

fn elaborate_error(src: &str) -> neo::error::Error {
    let mut globals = new_globals().expect("prelude");
    let ast = parse_source(src).expect("parse");
    elaborate_program(&mut globals, &ast).expect_err("expected an error")
}

fn call(globals: &Globals, name: &str, args: &[V]) -> V {
    let mut v: V = Rc::new(Val::Glob(name.to_string()));
    for a in args {
        v = vapp(globals, v, a.clone());
    }
    force(globals, v)
}

fn u32_value(n: u32) -> V {
    vprimlit(PrimLit::U32(n))
}

#[test]
fn array_length_and_get_are_o1() {
    let globals =
        define("fn array_probe(a: Array[U32], i: U32): U32 {\n  a.get(i) + a.length()\n}\n");
    let array = Rc::new(Val::Array(Rc::new(RefCell::new(vec![
        u32_value(10),
        u32_value(20),
        u32_value(30),
    ]))));
    let result = call(&globals, "array_probe", &[array, u32_value(1)]);
    match &*result {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 23),
        other => panic!("expected U32 23, got {other:?}"),
    }
}

#[test]
fn array_push_and_set_mutate_in_place() {
    let globals = define(
        "fn push_probe(xs: List[U32]): U32 {\n  let mut a = xs.to_array()\n  let p = a.push(40u32)\n  let s = a.set(0u32, 99u32)\n  a.get(0u32) + a.length()\n}\n",
    );
    let unit = vprimty(PrimTy::U32);
    let list = vctor(
        "List",
        1,
        vec![
            unit.clone(),
            u32_value(1),
            vctor(
                "List",
                1,
                vec![unit.clone(), u32_value(2), vctor("List", 0, vec![unit])],
            ),
        ],
    );
    let result = call(&globals, "push_probe", &[list]);
    match &*result {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 102),
        other => panic!("expected U32 102, got {other:?}"),
    }
}

#[test]
fn array_from_list_copies_all_elements() {
    let globals = define("fn from_list_probe(xs: List[U32]): U32 {\n  xs.to_array().length()\n}\n");
    let unit = vprimty(PrimTy::U32);
    let list = vctor(
        "List",
        1,
        vec![
            unit.clone(),
            u32_value(7),
            vctor(
                "List",
                1,
                vec![unit.clone(), u32_value(8), vctor("List", 0, vec![unit])],
            ),
        ],
    );
    let result = call(&globals, "from_list_probe", &[list]);
    match &*result {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 2),
        other => panic!("expected U32 2, got {other:?}"),
    }
}

#[test]
fn pool_arena_indexing() {
    let globals = define(
        "enum Node {\n  N(U32, U32)\n}\nfn node_tag(n: Node): U32 {\n  match n {\n    N(tag, _) => tag\n  }\n}\nfn arena_probe(): Bool {\n  let empty: List[Node] = Nil\n  let mut pool = empty.to_array()\n  let a = pool.length()\n  let ua = pool.push(N(10u32, 0u32))\n  let b = pool.length()\n  let ub = pool.push(N(20u32, a))\n  let first = pool.get(a)\n  let second = pool.get(b)\n  node_tag(first) + node_tag(second) == 30u32\n}\n",
    );
    let result = call(&globals, "arena_probe", &[]);
    match &*result {
        Val::Ctor(name, index, _) if name == "Bool" => assert_eq!(*index, 1, "expected True"),
        other => panic!("expected Bool, got {other:?}"),
    }
}

#[test]
fn subscript_reads_and_writes() {
    let globals = define(
        r#"
fn bump(a: &mut Array[U32], i: U32): Unit {
  a[i] = a[i] + 1u32
}

fn probe(): U32 {
  let empty: List[U32] = Nil
  let mut pool = empty.to_array()
  let u0 = pool.push(10u32)
  let u1 = pool.push(20u32)
  let before = pool[0]
  let u = bump(pool, 0u32)
  let after = pool[0]
  before + after
}
"#,
    );
    let result = call(&globals, "probe", &[]);
    match &*result {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 21),
        other => panic!("expected U32, got {other:?}"),
    }
}

#[test]
fn array_truncate_shrinks_and_reuses_capacity() {
    let globals = define(
        "fn trunc_probe(xs: List[U32]): U32 {\n  let mut a = xs.to_array()\n  let u = a.truncate(1u32)\n  let w = a.truncate(0u32)\n  a.length()\n}\n",
    );
    let unit = vprimty(PrimTy::U32);
    let list = vctor(
        "List",
        1,
        vec![
            unit.clone(),
            u32_value(1),
            vctor(
                "List",
                1,
                vec![unit.clone(), u32_value(2), vctor("List", 0, vec![unit])],
            ),
        ],
    );
    let result = call(&globals, "trunc_probe", &[list]);
    match &*result {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 0),
        other => panic!("expected U32 0, got {other:?}"),
    }
}

#[test]
fn array_truncate_preserves_prefix() {
    let globals = define(
        "fn trunc_prefix(xs: List[U32]): U32 {\n  let mut a = xs.to_array()\n  let u = a.truncate(2u32)\n  a.get(0u32) + a.get(1u32) + a.length()\n}\n",
    );
    let unit = vprimty(PrimTy::U32);
    let list = vctor(
        "List",
        1,
        vec![
            unit.clone(),
            u32_value(10),
            vctor(
                "List",
                1,
                vec![unit.clone(), u32_value(20), vctor("List", 0, vec![unit])],
            ),
        ],
    );
    let result = call(&globals, "trunc_prefix", &[list]);
    match &*result {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 32),
        other => panic!("expected U32 32, got {other:?}"),
    }
}

#[test]
fn allows_shared_reborrow_of_an_array() {
    let globals = define(
        r#"
fn len(a: &Array[U32]): U32 {
  a.length()
}

fn probe(a: &Array[U32]): U32 {
  len(a) + len(a)
}
"#,
    );
    let array = Rc::new(Val::Array(Rc::new(RefCell::new(vec![
        u32_value(10),
        u32_value(20),
    ]))));
    let result = call(&globals, "probe", &[array]);
    match &*result {
        Val::PrimLit(PrimLit::U32(n)) => assert_eq!(*n, 4),
        other => panic!("expected U32 4, got {other:?}"),
    }
}

#[test]
fn rejects_mutation_through_owned_receiver() {
    let err = elaborate_error(
        r#"
fn probe(x: Array[U32]): Unit {
  x.push(1u32)
}
"#,
    );
    assert!(err.message.contains("mutable place"), "{}", err.message);
}

#[test]
fn rejects_mutation_through_shared_receiver() {
    let err = elaborate_error(
        r#"
fn probe(x: &Array[U32]): Unit {
  x.push(1u32)
}
"#,
    );
    assert!(err.message.contains("mutable place"), "{}", err.message);
}

#[test]
fn rejects_mutation_through_immutable_binding() {
    let err = elaborate_error(
        r#"
fn probe(): Unit {
  let empty: List[U32] = Nil
  let pool = empty.to_array()
  pool.push(1u32)
}
"#,
    );
    assert!(err.message.contains("mutable place"), "{}", err.message);
}

#[test]
fn rejects_borrow_escaping_as_owned_return() {
    let err = elaborate_error(
        r#"
fn leak(x: &Array[U32]): Array[U32] {
  x
}
"#,
    );
    assert!(err.message.contains("borrow"), "{}", err.message);
}

#[test]
fn rejects_borrow_passed_to_owned_parameter() {
    let err = elaborate_error(
        r#"
fn take(x: Array[U32]): U32 {
  x.length()
}

fn probe(x: &Array[U32]): U32 {
  take(x)
}
"#,
    );
    assert!(err.message.contains("borrow"), "{}", err.message);
}

#[test]
fn rejects_overlapping_mutable_borrows() {
    let err = elaborate_error(
        r#"
fn touch(a: &mut Array[U32], b: &mut Array[U32]): Unit {
  a.push(1u32)
}

fn probe(x: &mut Array[U32]): Unit {
  touch(x, x)
}
"#,
    );
    assert!(err.message.contains("more than once"), "{}", err.message);
}

#[test]
fn rejects_assignment_through_immutable_place() {
    let err = elaborate_error(
        r#"
fn probe(): Unit {
  let empty: List[U32] = Nil
  let pool = empty.to_array()
  pool[0] = 1u32
  Unit
}
"#,
    );
    assert!(err.message.contains("immutable place"), "{}", err.message);
}

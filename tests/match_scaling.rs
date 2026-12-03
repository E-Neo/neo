#![cfg(not(target_family = "wasm"))]
use neo::core::PrimLit;
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::{force, vapp};
use neo::prelude::new_globals;
use neo::value::{V, Val};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

fn with_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}
fn load() -> Globals {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1/driver.neo");
    let program = neo::load::parse_file(path).expect("load");
    let mut globals = new_globals().expect("prelude");
    elaborate_program(&mut globals, &program).expect("elab");
    globals
}
fn call(globals: &Globals, name: &str, bytes: &[u8]) -> V {
    let f: V = Rc::new(Val::Glob(name.to_string()));
    let a: V = Rc::new(Val::PrimLit(PrimLit::Bytes(Rc::from(bytes))));
    force(globals, vapp(globals, f, a))
}
fn text(v: &V) -> String {
    match &**v {
        Val::PrimLit(PrimLit::Str(b)) => String::from_utf8(b.to_vec()).unwrap(),
        o => format!("{o:?}"),
    }
}

fn source(n: usize) -> String {
    let mut s = String::from("enum E {\n");
    for i in 0..n {
        s.push_str(&format!("  C{i}\n"));
    }
    s.push_str("}\nfn f(e: E): U32 {\n  match e {\n");
    for i in 0..n {
        s.push_str(&format!("    C{i} => {i}u32\n"));
    }
    s.push_str("  }\n}\n");
    s
}

#[test]
#[ignore = "diagnostic: match-arm elaboration scaling"]
fn match_scaling() {
    with_stack(|| {
        let g = load();
        for n in [10usize, 20, 40, 80, 120] {
            let src = source(n);
            let t = Instant::now();
            let r = text(&call(&g, "elab::debug_run", src.as_bytes()));
            eprintln!("n={n} arms: {:?} -> {r}", t.elapsed());
        }
    });
}

fn ctor_count_source(m: usize, n: usize) -> String {
    let mut s = String::from("enum E {\n");
    for i in 0..m {
        s.push_str(&format!("  C{i}\n"));
    }
    s.push_str("}\nfn g(x: U32): U32 {\n  x\n}\n");
    for i in 0..n {
        s.push_str(&format!("fn f{i}(x: U32): U32 {{\n  g(x)\n}}\n"));
    }
    s
}

#[test]
#[ignore = "diagnostic: constructor-count elaboration scaling"]
fn ctor_count_scaling() {
    with_stack(|| {
        let g = load();
        for m in [10usize, 50, 100, 200, 400] {
            let src = ctor_count_source(m, 100);
            let t = Instant::now();
            let r = text(&call(&g, "elab::debug_run", src.as_bytes()));
            eprintln!("ctors={m} fns=100: {:?} -> {r}", t.elapsed());
        }
    });
}

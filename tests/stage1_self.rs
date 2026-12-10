//! Stage 1 self-hosting harness: source conversion, parsing, and bootstrap.

#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;
use std::rc::Rc;

use neo::core::{PrimLit, const_};
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::{eval, force};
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

fn call(globals: &Globals, name: &str) -> V {
    force(globals, eval(globals, &Vec::new(), &const_(name)))
}

fn u32_of(globals: &Globals, name: &str) -> u32 {
    match &*call(globals, name) {
        Val::PrimLit(PrimLit::U32(n)) => *n,
        other => panic!("`{name}` is not U32: {other:?}"),
    }
}

fn bytes_value(bytes: &[u8]) -> V {
    V::from(Val::PrimLit(PrimLit::Bytes(Rc::from(bytes))))
}

fn apply_bytes(globals: &Globals, name: &str, bytes: &[u8]) -> V {
    let value: V = Rc::new(Val::Glob(name.to_string()));
    force(globals, neo::eval::vapp(globals, value, bytes_value(bytes)))
}

fn read(relative: &str) -> Vec<u8> {
    std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative)).expect("read source")
}

#[test]
fn source_chunking_matches_byte_length() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        let bytes = vec![b'a'; 2500];
        let value = apply_bytes(&globals, "frontend::source::bytes_len_via_list", &bytes);
        let Val::PrimLit(PrimLit::U32(length)) = &*value else {
            panic!("source::bytes_len_via_list did not return U32");
        };
        assert_eq!(*length as usize, bytes.len());
        assert_eq!(
            u32_of(&globals, "tests::frontend_checks::demo_source_list"),
            1
        );
    });
}

#[test]
fn entry_parses_small_stage1_source() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        assert_eq!(
            u32_of(&globals, "tests::frontend_checks::demo_entry_parse"),
            1
        );
        let bytes = read("stage1/frontend/entry.neo");
        let value = apply_bytes(&globals, "frontend::entry::parse_source", &bytes);
        let Val::Ctor(name, 0, _) = &*value else {
            panic!("small Stage 1 source did not parse: {value:?}");
        };
        assert_eq!(name, "Result");
    });
}

fn neo_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            neo_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("neo") {
            out.push(path);
        }
    }
}

#[test]
fn every_stage1_source_parses() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1");
        let mut paths = Vec::new();
        neo_files(&root, &mut paths);
        paths.sort();
        assert!(!paths.is_empty());
        for path in paths {
            let bytes = std::fs::read(&path).expect("read source");
            let value = apply_bytes(&globals, "frontend::entry::parse_source", &bytes);
            match &*value {
                Val::Ctor(name, 0, _) => assert_eq!(name, "Result"),
                other => panic!("{} did not parse: {other:?}", path.display()),
            }
        }
    });
}

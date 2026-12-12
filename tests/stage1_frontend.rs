//! Stage 1 frontend and codegen slices.

#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;

use neo::core::{PrimLit, const_};
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::{eval, force};
use neo::prelude::new_globals;
use neo::value::{V, Val, vprimlit};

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
    let program = neo::load::parse_file(path).expect("load Stage 1 slice");
    let mut globals = new_globals().expect("prelude");
    elaborate_program(&mut globals, &program).expect("elaborate Stage 1 slice");
    globals
}

fn call(globals: &Globals, name: &str) -> V {
    force(globals, eval(globals, &Vec::new(), &const_(name)))
}

fn bytes_value(bytes: &[u8]) -> V {
    vprimlit(PrimLit::Bytes(Rc::from(bytes)))
}

fn call_bytes(globals: &Globals, name: &str, shell: &[u8], core: &[u8]) -> V {
    let mut value: V = Rc::new(Val::Glob(name.to_string()));
    value = neo::eval::vapp(globals, value, bytes_value(shell));
    value = neo::eval::vapp(globals, value, bytes_value(core));
    force(globals, value)
}

fn first_core_module(component: &[u8]) -> &[u8] {
    let mut pos = 8;
    while pos < component.len() {
        let id = component[pos];
        pos += 1;
        let mut shift = 0;
        let mut size = 0usize;
        loop {
            let byte = component[pos];
            pos += 1;
            size |= ((byte & 0x7f) as usize) << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        if id == 1 {
            return &component[pos..pos + size];
        }
        pos += size;
    }
    panic!("component has no core module");
}

fn component_shell() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("crates/neo-codegen/src/component_shell.wasm");
    std::fs::read(&path).expect("read component shell")
}

/// Splice a Stage 1 core module into the frozen component shell and run it.
fn run_core_module(name: &str, core: &[u8]) -> std::process::ExitStatus {
    let component =
        neo::codegen::splice_core_module(&component_shell(), core).expect("splice component");
    let path =
        std::env::temp_dir().join(format!("neo-stage1-run-{}-{name}.wasm", std::process::id()));
    std::fs::write(&path, &component).expect("write component");
    let out = Command::new("wasmtime")
        .arg(&path)
        .output()
        .expect("run component");
    let _ = std::fs::remove_file(&path);
    assert!(
        out.status.code().is_some(),
        "{name}: component did not exit: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.status
}

fn u32_of(globals: &Globals, name: &str) -> u32 {
    match &*call(globals, name) {
        Val::PrimLit(PrimLit::U32(n)) => *n,
        other => panic!("`{name}` is not U32: {other:?}"),
    }
}

#[test]
fn frontend_lexes_and_parses() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        assert_eq!(
            u32_of(&globals, "tests::frontend_checks::demo_parse_add"),
            6
        );
    });
}

#[test]
fn loader_recognises_module_declarations() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        assert_eq!(
            u32_of(&globals, "tests::frontend_checks::demo_loader_lines"),
            7
        );
    });
}

#[test]
fn codegen_emits_valid_wasm() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        let value = call(&globals, "tests::codegen_checks::demo_module");
        let Val::PrimLit(PrimLit::Bytes(bytes)) = &*value else {
            panic!("wasm::demo_module is not Bytes: {value:?}");
        };
        assert_eq!(&bytes[..4], b"\0asm");
        if Command::new("wasm-tools")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let path =
            std::env::temp_dir().join(format!("neo-stage1-wasm-{}.wasm", std::process::id()));
        std::fs::write(&path, &**bytes).expect("write module");
        let out = Command::new("wasm-tools")
            .arg("validate")
            .arg(&path)
            .output()
            .expect("run wasm-tools");
        let _ = std::fs::remove_file(&path);
        assert!(
            out.status.success(),
            "wasm-tools rejected the module: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    });
}

#[test]
fn codegen_emits_calling_module() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        let value = call(&globals, "tests::codegen_checks::demo_functions");
        let Val::PrimLit(PrimLit::Bytes(bytes)) = &*value else {
            panic!("wasm::demo_functions is not Bytes: {value:?}");
        };
        if Command::new("wasm-tools")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let path =
            std::env::temp_dir().join(format!("neo-stage1-call-{}.wasm", std::process::id()));
        std::fs::write(&path, &**bytes).expect("write module");
        let out = Command::new("wasm-tools")
            .arg("validate")
            .arg(&path)
            .output()
            .expect("run wasm-tools");
        assert!(
            out.status.success(),
            "wasm-tools rejected the module: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if Command::new("wasmtime").arg("--version").output().is_ok() {
            let run = Command::new("wasmtime")
                .arg("run")
                .arg("--invoke")
                .arg("main")
                .arg(&path)
                .output()
                .expect("run wasmtime");
            assert!(
                run.status.success(),
                "wasmtime failed: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42");
        }
        let _ = std::fs::remove_file(&path);
    });
}

#[test]
fn codegen_emits_memory_module() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        let value = call(&globals, "tests::codegen_checks::demo_memory");
        let Val::PrimLit(PrimLit::Bytes(bytes)) = &*value else {
            panic!("wasm::demo_memory is not Bytes: {value:?}");
        };
        if Command::new("wasm-tools")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let path =
            std::env::temp_dir().join(format!("neo-stage1-memory-{}.wasm", std::process::id()));
        std::fs::write(&path, &**bytes).expect("write module");
        let out = Command::new("wasm-tools")
            .arg("validate")
            .arg(&path)
            .output()
            .expect("run wasm-tools");
        let _ = std::fs::remove_file(&path);
        assert!(
            out.status.success(),
            "wasm-tools rejected the module: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    });
}

#[test]
fn driver_runs_as_a_component() {
    with_stack(|| {
        let globals = load("stage1/driver.neo");
        let dir = std::env::temp_dir().join(format!("neo-stage1-driver-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("input.neo"), "fn main(): U32 { 42u32 }\n").expect("input");
        let wasm = dir.join("driver.wasm");
        neo::codegen::build_component(&globals, &wasm).expect("build driver");
        let out = Command::new("wasmtime")
            .current_dir(&dir)
            // The native emitter allocates many debug locals per function;
            // the self-hosted release compiler still runs at the default.
            .arg("-W")
            .arg("max-wasm-stack=8388608")
            .arg("--dir")
            .arg(".")
            .arg(&wasm)
            .arg("build")
            .arg("input.neo")
            .arg("-o")
            .arg("output.wasm")
            .output()
            .expect("run driver");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "");
        assert_eq!(out.status.code(), Some(0));
        let module = dir.join("output.wasm");
        let bytes = std::fs::read(&module).expect("emitted module");
        assert_eq!(&bytes[..4], b"\0asm");
        if Command::new("wasm-tools").arg("--version").output().is_ok() {
            let valid = Command::new("wasm-tools")
                .arg("validate")
                .arg(&module)
                .output()
                .expect("validate emitted module");
            assert!(
                valid.status.success(),
                "{}",
                String::from_utf8_lossy(&valid.stderr)
            );
            let status = Command::new("wasmtime")
                .current_dir(&dir)
                .arg(&module)
                .output()
                .expect("run emitted component");
            assert_eq!(status.status.code(), Some(42));
        }
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn stage1_splices_the_component_shell() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        let shell_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("crates/neo-codegen/src/component_shell.wasm");
        let shell = std::fs::read(&shell_path).expect("read shell");
        let core = first_core_module(&shell).to_vec();
        let value = call_bytes(&globals, "codegen::component::splice", &shell, &core);
        let Val::Ctor(name, index, args) = &*value else {
            panic!("expected a Result, got {value:?}");
        };
        assert_eq!(name, "Result");
        assert_eq!(*index, 0);
        let bytes = match &*args[args.len() - 1] {
            Val::PrimLit(PrimLit::Bytes(bytes)) => bytes.clone(),
            other => panic!("expected Bytes, got {other:?}"),
        };
        assert_eq!(
            &*bytes, &shell,
            "splicing the same core must preserve the shell"
        );
        if Command::new("wasm-tools").arg("--version").output().is_ok() {
            let path = std::env::temp_dir()
                .join(format!("neo-stage1-component-{}.wasm", std::process::id()));
            std::fs::write(&path, &*bytes).expect("write component");
            let out = Command::new("wasm-tools")
                .arg("validate")
                .arg(&path)
                .output()
                .expect("validate");
            let _ = std::fs::remove_file(&path);
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    });
}

fn apply_bytes(globals: &Globals, name: &str, bytes: &[u8]) -> V {
    let value: V = Rc::new(Val::Glob(name.to_string()));
    force(globals, neo::eval::vapp(globals, value, bytes_value(bytes)))
}

const STAGE1_TOKEN_NAMES: [&str; 55] = [
    "TkIdent",
    "TkNum",
    "TkNumU32",
    "TkStr",
    "TkBytes",
    "TkAs",
    "TkEnum",
    "TkExtern",
    "TkFn",
    "TkImpl",
    "TkLet",
    "TkMatch",
    "TkMod",
    "TkProp",
    "TkPub",
    "TkStruct",
    "TkType",
    "TkTypeAlias",
    "TkUse",
    "TkEqEq",
    "TkArrow",
    "TkFatArrow",
    "TkEq",
    "TkPlus",
    "TkMinus",
    "TkStar",
    "TkSlash",
    "TkPercent",
    "TkAmp",
    "TkPipe",
    "TkCaret",
    "TkShl",
    "TkShr",
    "TkLt",
    "TkLe",
    "TkGt",
    "TkGe",
    "TkNe",
    "TkLParen",
    "TkRParen",
    "TkLBracket",
    "TkRBracket",
    "TkLBrace",
    "TkRBrace",
    "TkComma",
    "TkDot",
    "TkColon",
    "TkColonColon",
    "TkSemicolon",
    "TkUnderscore",
    "TkNewline",
    "TkHash",
    "TkAssertEq",
    "TkFile",
    "TkEof",
];

fn stage0_tokens(src: &str) -> Result<Vec<(String, Option<String>)>, ()> {
    let tokens = neo::lexer::lex(src).map_err(|_| ())?;
    Ok(tokens
        .into_iter()
        .map(|token| match token.tok {
            neo::lexer::Tok::Ident(name) => ("TkIdent".to_string(), Some(name)),
            neo::lexer::Tok::Numeral(n, Some(_)) => ("TkNumU32".to_string(), Some(n.to_string())),
            neo::lexer::Tok::Numeral(n, None) => ("TkNum".to_string(), Some(n.to_string())),
            neo::lexer::Tok::Str(bytes) => ("TkStr".to_string(), Some(format!("{bytes:?}"))),
            neo::lexer::Tok::Bytes(bytes) => ("TkBytes".to_string(), Some(format!("{bytes:?}"))),
            other => (format!("Tk{other:?}"), None),
        })
        .collect())
}

fn token_payload(index: usize, args: &[V]) -> Option<String> {
    match index {
        0 => match args.first().map(|arg| &**arg) {
            Some(Val::PrimLit(PrimLit::Str(bytes))) => {
                Some(String::from_utf8_lossy(bytes).to_string())
            }
            _ => None,
        },
        1 | 2 => match args.first().map(|arg| &**arg) {
            Some(Val::PrimLit(PrimLit::U32(n))) => Some(n.to_string()),
            _ => None,
        },
        3 | 4 => match args.first().map(|arg| &**arg) {
            Some(Val::PrimLit(PrimLit::Bytes(bytes))) => Some(format!("{bytes:?}")),
            _ => None,
        },
        _ => None,
    }
}

fn stage1_tokens(globals: &Globals, src: &str) -> Result<Vec<(String, Option<String>)>, ()> {
    let value = apply_bytes(globals, "frontend::full_lexer::lex_source", src.as_bytes());
    let Val::Ctor(name, 0, args) = &*value else {
        return Err(());
    };
    if name != "Result" {
        return Err(());
    }
    let mut current = args.last().cloned().ok_or(())?;
    let mut out = Vec::new();
    loop {
        match &*current {
            Val::Ctor(list, 0, _) if list == "List" => break,
            Val::Ctor(list, 1, parts) if list == "List" && parts.len() == 3 => {
                let lexeme = &parts[1];
                let Val::Ctor(_, 0, lexeme_parts) = &**lexeme else {
                    return Err(());
                };
                if lexeme_parts.len() != 2 {
                    return Err(());
                }
                let Val::Ctor(_, index, token_args) = &*lexeme_parts[0] else {
                    return Err(());
                };
                let name = STAGE1_TOKEN_NAMES.get(*index).ok_or(())?.to_string();
                out.push((name, token_payload(*index, token_args)));
                current = parts[2].clone();
            }
            _ => return Err(()),
        }
    }
    Ok(out)
}

#[test]
fn full_lexer_matches_stage0() {
    let sources = [
        "fn f(x: U32): U32 { x }",
        "enum IxVec[A: Type, n: Nat] {\n  Vnil : IxVec[A, Zero]\n  Vcons(m: Nat, x: A, xs: IxVec[A, m]) : IxVec[A, Succ(m)]\n}",
        "// comment\nlet x = 1u32 + 2u32 * 3u32",
        "match x {\n  A => b\"\\x41\\x42\"\n  B => \"hi\\n\"\n}",
        "(a\n+ b)\n[c\nd]",
        "pub mod m { pub use super::x }\nimpl[T: Type] List[T] { pub fn len(self: List[T]): Nat { Zero } }",
        "fn g() { x << 1 >> 2 <= 3 >= 4 != 5 == 6 => 7 -> 8 }",
    ];
    with_stack(move || {
        let globals = load("stage1/tests_native.neo");
        for src in sources {
            let stage0 = stage0_tokens(src).expect("Stage 0 lexes");
            let stage1 = stage1_tokens(&globals, src).expect("Stage 1 lexes");
            assert_eq!(stage1, stage0, "token mismatch for source:\n{src}");
        }
    });
}

#[test]
fn full_lexer_rejects_like_stage0() {
    let sources = ["\"unterminated", "b\"\\xff\"", "\"\\q\"", "1 +"];
    with_stack(move || {
        let globals = load("stage1/tests_native.neo");
        for src in sources {
            let stage0 = stage0_tokens(src).is_err();
            let stage1 = stage1_tokens(&globals, src).is_err();
            assert_eq!(stage1, stage0, "error verdict differs for:\n{src}");
        }
    });
}

#[test]
fn stage1_rejects_overflowing_u32_literals() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        assert!(stage1_tokens(&globals, "4294967295u32").is_ok());
        assert!(stage1_tokens(&globals, "4294967296u32").is_err());
        assert!(stage1_tokens(&globals, "9999999999u32").is_err());
    });
}

fn stage1_parse_ok(globals: &Globals, src: &str) -> bool {
    let value = apply_bytes(
        globals,
        "frontend::full_parser::blocks::parse_source_default",
        src.as_bytes(),
    );
    match &*value {
        Val::Ctor(name, 0, _) if name == "Result" => true,
        Val::Ctor(name, 1, _) if name == "Result" => false,
        other => panic!("unexpected parser result: {other:?}"),
    }
}

#[test]
fn full_parser_matches_stage0_acceptance() {
    let sources = [
        "",
        "fn f(x: U32): U32 { x }",
        "enum IxVec[A: Type, n: Nat] : Type {\n  Vnil : IxVec[A, Zero]\n  Vcons(m: Nat, x: A, xs: IxVec[A, m]) : IxVec[A, Succ(m)]\n}",
        "mod m {\n  pub fn f(): Nat { Zero }\n}\n",
        "mod m;\n",
        "use a::b::{c, d::e as f}\n",
        "use a::*\n",
        "extern fn write(s: String): IO[Result[Unit, IoError]] = \"wasi:cli/stderr@0.2.9#write\"",
        "impl[T: Type] List[T] {\n  pub fn len(self: List[T]): Nat { Zero }\n}\n",
        "fn f(x: Nat): Nat {\n  match x {\n    Zero => Zero\n    Succ(k) => k\n  }\n}\n",
        "fn f(x: Nat): Nat {\n  let y: Nat = x\n  y\n}\n",
        "fn f(g: fn(Nat) -> Nat): Nat { g(Zero) }",
        "fn f(): Prop { (Zero : Nat) == Zero }",
        "fn f(): Prop { Refl }",
        "fn f(): Nat { { Zero } }",
        "fn f(a: Nat, b: Nat): Bool {\n  a + b * 2u32 - 1u32 / 1u32 % 1u32 < b\n}\n",
        "fn f(): U32 {\n  (1u32 << 2u32) >> 1u32 & 3u32 | 4u32 ^ 5u32\n}\n",
        "fn f() { x }",
        "fn f(): Nat {\n  x +\n}\n",
        "fn f(: Nat) { Zero }",
        "use a::\n",
        "enum E {\n  A(\n}\n",
        "fn f(): Nat { let x = Zero }\n",
        "fn f(p: &mut Vec[U32]): Unit {\n  p.push(1u32)\n  p.push(2u32)\n}\n",
        "fn f(): Nat {\n  1u32\n  2u32\n}\n",
        "fn f(): Nat { 1u32 2u32 }\n",
    ];
    with_stack(move || {
        let globals = load("stage1/tests_native.neo");
        for src in sources {
            let stage0 = neo::parser::parse_source(src).is_ok();
            let stage1 = stage1_parse_ok(&globals, src);
            assert_eq!(stage1, stage0, "parse verdict differs for source:\n{src}");
        }
    });
}

fn call_u32_bytes(globals: &Globals, name: &str, n: u32, bytes: &[u8]) -> V {
    let mut value: V = Rc::new(Val::Glob(name.to_string()));
    value = neo::eval::vapp(globals, value, vprimlit(PrimLit::U32(n)));
    value = neo::eval::vapp(globals, value, bytes_value(bytes));
    force(globals, value)
}

#[test]
fn stage1_lowers_u32_programs() {
    with_stack(|| {
        let globals = load("stage1/driver.neo");
        let cases = [
            ("literal", "fn main(): U32 { 42u32 }", "42"),
            ("add", "fn main(): U32 { 40u32 + 2u32 }", "42"),
            (
                "call",
                "fn add(a: U32, b: U32): U32 { a + b }\nfn main(): U32 { add(40u32, 2u32) }",
                "42",
            ),
            (
                "let",
                "fn main(): U32 {\n  let x: U32 = 40u32\n  x + 2u32\n}",
                "42",
            ),
            (
                "str_length",
                "fn main(): U32 { str_length(\"hello\") }",
                "5",
            ),
            (
                "empty_str_length",
                "fn main(): U32 { str_length(\"\") }",
                "0",
            ),
            (
                "str_ctor_suffix",
                "fn main(): U32 { str_length(\"Bool::True\") }",
                "10",
            ),
            (
                "bytes_length",
                "fn main(): U32 { bytes_length(b\"\\x01\\x02\\x03\") }",
                "3",
            ),
            (
                "bytes_hex_length",
                "fn main(): U32 { bytes_length(b\"\\xde\\xad\\xbe\\xef\") }",
                "4",
            ),
            (
                "ctor_match",
                "enum Pair {\n  P(U32, U32)\n}\nfn main(): U32 {\n  match P(40u32, 2u32) {\n    P(a, b) => a + b\n  }\n}",
                "42",
            ),
            (
                "nullary_match",
                "enum Color {\n  Red\n  Green\n}\nfn main(): U32 {\n  match Green {\n    Red => 0u32\n    Green => 42u32\n  }\n}",
                "42",
            ),
            (
                "str_eq",
                "fn main(): U32 {\n  match \"ab\" == \"ab\" {\n    True => 42u32\n    False => 0u32\n  }\n}",
                "42",
            ),
            (
                "str_eq_false",
                "fn main(): U32 {\n  match \"ab\" == \"ac\" {\n    True => 0u32\n    False => 42u32\n  }\n}",
                "42",
            ),
            (
                "str_concat_len",
                "fn main(): U32 { str_length(str_concat(\"ab\", \"cde\")) }",
                "5",
            ),
            (
                "str_slice_len",
                "fn main(): U32 { str_length(str_slice(\"hello\", 1u32, 3u32)) }",
                "2",
            ),
            (
                "bytes_get",
                "fn main(): U32 { bytes_get(b\"\\x41\\x42\", 1u32) }",
                "66",
            ),
            (
                "bytes_from_u32_len",
                "fn main(): U32 { bytes_length(bytes_from_u32(65u32)) }",
                "1",
            ),
            (
                "indirect_call",
                "fn apply(f: fn(U32) -> U32, x: U32): U32 {\n  f(x)\n}\nfn inc(x: U32): U32 {\n  x + 1u32\n}\nfn main(): U32 {\n  apply(inc, 41u32)\n}",
                "42",
            ),
            (
                "local_lambda",
                "fn main(): U32 {\n  let a = 40u32\n  let f = fn(x: U32) => x + a\n  f(2u32)\n}",
                "42",
            ),
            (
                "return_closure",
                "fn make(): fn(U32) -> U32 {\n  fn(x: U32) => x + 40u32\n}\nfn main(): U32 {\n  let f = make()\n  f(2u32)\n}",
                "42",
            ),
            (
                "return_capture",
                "fn make(n: U32): fn(U32) -> U32 {\n  fn(x: U32) => x + n\n}\nfn main(): U32 {\n  let f = make(40u32)\n  f(2u32)\n}",
                "42",
            ),
            (
                "bytes_to_str",
                "fn main(): U32 {\n  match b\"AB\".to_str() {\n    Ok(s) => str_length(s)\n    Err(e) => 0u32\n  }\n}",
                "2",
            ),
            (
                "list_reverse",
                "fn main(): U32 {\n  let xs: List[U32] = Cons(1u32, Cons(2u32, Nil))\n  match xs.reverse() {\n    Cons(x, _) => x\n    Nil => 0u32\n  }\n}",
                "2",
            ),
            (
                "list_append",
                "fn main(): U32 {\n  let xs: List[U32] = Cons(1u32, Nil)\n  let ys: List[U32] = xs.append(Cons(2u32, Nil))\n  match ys {\n    Cons(x, rest) => match rest {\n      Cons(y, _) => x + y\n      Nil => 0u32\n    }\n    Nil => 0u32\n  }\n}",
                "3",
            ),
            (
                "comparison_match",
                "fn main(): U32 {\n  match 1u32 < 2u32 {\n    True => 42u32\n    False => 0u32\n  }\n}",
                "42",
            ),
            (
                "unsigned_ge",
                "fn main(): U32 {\n  match 268435456u32 >= 2147483648u32 {\n    True => 0u32\n    False => 42u32\n  }\n}",
                "42",
            ),
            (
                "unsigned_ge_true",
                "fn main(): U32 {\n  match 2147483648u32 >= 1u32 {\n    True => 42u32\n    False => 0u32\n  }\n}",
                "42",
            ),
            (
                "unsigned_gt",
                "fn main(): U32 {\n  match 4294967295u32 > 0u32 {\n    True => 42u32\n    False => 0u32\n  }\n}",
                "42",
            ),
            ("div_zero", "fn main(): U32 {\n  7u32 / 0u32\n}", "0"),
            ("rem_zero", "fn main(): U32 {\n  7u32 % 0u32\n}", "0"),
        ];
        let dir = std::env::temp_dir().join(format!("neo-stage1-lower-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let tools = Command::new("wasm-tools").arg("--version").output().is_ok();
        for (name, source, expected) in cases {
            let value = call_u32_bytes(
                &globals,
                "codegen::compile_source",
                20_000,
                source.as_bytes(),
            );
            let Val::Ctor(kind, index, args) = &*value else {
                panic!("{name}: expected a Result, got {value:?}");
            };
            assert_eq!(kind, "Result");
            assert_eq!(*index, 0usize, "{name}: lowering failed: {value:?}");
            let bytes = match &*args[args.len() - 1] {
                Val::PrimLit(PrimLit::Bytes(bytes)) => bytes.clone(),
                other => panic!("{name}: expected Bytes, got {other:?}"),
            };
            let module = dir.join(format!("{name}.wasm"));
            std::fs::write(&module, &*bytes).expect("write module");
            if tools {
                let valid = Command::new("wasm-tools")
                    .arg("validate")
                    .arg(&module)
                    .output()
                    .expect("validate");
                assert!(
                    valid.status.success(),
                    "{name}: {}",
                    String::from_utf8_lossy(&valid.stderr)
                );
            }
            let status = run_core_module(name, &bytes);
            assert_eq!(
                status.code(),
                Some(expected.parse::<i32>().expect("exit code")),
                "{name}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn stage1_runs_io_programs() {
    with_stack(|| {
        let globals = load("stage1/driver.neo");
        let cases = [
            ("io_pure", "fn main(): IO[U32] { IO::pure(42u32) }", "42"),
            (
                "io_bind",
                "fn main(): IO[U32] {\n  IO::bind(IO::pure(40u32), fn(x: U32) => IO::pure(x + 2u32))\n}",
                "42",
            ),
            (
                "io_bind_named",
                "fn step(x: U32): IO[U32] { IO::pure(x + 2u32) }\nfn main(): IO[U32] { IO::bind(IO::pure(40u32), step) }",
                "42",
            ),
            (
                "io_result_ok",
                "fn main(): IO[Result[U32, IoError]] { IO::pure(Ok(42u32)) }",
                "42",
            ),
            (
                "io_result_err",
                "fn main(): IO[Result[U32, IoError]] { IO::pure(Err(InvalidInput)) }",
                "1",
            ),
            (
                "io_bind_ok",
                "fn main(): IO[Result[U32, IoError]] {\n  IO::bind(IO::pure(1u32), fn(x: U32) => IO::pure(Ok(x + 41u32)))\n}",
                "42",
            ),
            (
                "io_bind_generic",
                "fn keep[T: Type](x: T): IO[T] {\n  IO::bind(IO::pure(x), fn(y: T) => IO::pure(y))\n}\nfn main(): IO[U32] {\n  IO::bind(keep(42u32), fn(n: U32) => IO::pure(n))\n}",
                "42",
            ),
        ];
        let dir = std::env::temp_dir().join(format!("neo-stage1-io-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let tools = Command::new("wasm-tools").arg("--version").output().is_ok();
        for (name, source, expected) in cases {
            let value = call_u32_bytes(
                &globals,
                "codegen::compile_source",
                50_000,
                source.as_bytes(),
            );
            let Val::Ctor(kind, index, args) = &*value else {
                panic!("{name}: expected a Result, got {value:?}");
            };
            assert_eq!(kind, "Result");
            assert_eq!(*index, 0usize, "{name}: lowering failed: {value:?}");
            let bytes = match &*args[args.len() - 1] {
                Val::PrimLit(PrimLit::Bytes(bytes)) => bytes.clone(),
                other => panic!("{name}: expected Bytes, got {other:?}"),
            };
            let module = dir.join(format!("{name}.wasm"));
            std::fs::write(&module, &*bytes).expect("write module");
            if tools {
                let valid = Command::new("wasm-tools")
                    .arg("validate")
                    .arg(&module)
                    .output()
                    .expect("validate");
                assert!(
                    valid.status.success(),
                    "{name}: {}",
                    String::from_utf8_lossy(&valid.stderr)
                );
            }
            let status = run_core_module(name, &bytes);
            assert_eq!(
                status.code(),
                Some(expected.parse::<i32>().expect("exit code")),
                "{name}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    });
}

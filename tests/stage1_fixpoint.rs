//! End-to-end self-hosting gate.
//!
//! Builds Stage 1 with the native compiler, asks Stage 1 to compile the whole
//! expanded compiler source (S2), then asks S2 to compile the same source
//! (S3), and requires `S2 == S3`. After the fixpoint it checks that S2 and S3
//! agree on every program in the corpus golden, and that accepted programs
//! produce byte-identical, valid core modules.
//!
//! This is slow (around a minute) and is `#[ignore]`d by default. Run it with:
//! `cargo test --test stage1_fixpoint -- --ignored --nocapture`.

#![cfg(not(target_family = "wasm"))]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::prelude::new_globals;

const MEMORY_MIB: u64 = 2048;
const STACK: &str = "536870912";

/// Corpus programs the self-hosted compiler does not handle yet. The
/// differential is a ratchet: remove an entry when its gap is fixed, and never
/// add one silently. The reason is documentation, not test input.
const KNOWN_GAPS: &[(&str, &str)] = &[
    (
        "examples/argument_elision.neo",
        "implicit argument elision is not inferred",
    ),
    (
        "examples/indexed_append.neo",
        "indexed enums in user programs",
    ),
    (
        "examples/indexed_match.neo",
        "indexed enums in user programs",
    ),
    ("examples/indexed_vec.neo", "indexed enums in user programs"),
    (
        "examples/methods.neo",
        "methods outside the self-hosted subset",
    ),
    (
        "examples/operators.neo",
        "overloaded Nat operators are not lowered",
    ),
    ("examples/proofs.neo", "dependent proof surface"),
    (
        "examples/stderr.neo",
        "stderr extern is not in the Stage 1 registry",
    ),
    (
        "examples/strings.neo",
        "String methods outside the self-hosted subset",
    ),
    (
        "examples/u32.neo",
        "codegen traps while compiling this program",
    ),
    (
        "tests/corpus/ambiguous_numeral.neo",
        "numeral defaulting check is missing",
    ),
    (
        "tests/corpus/internal_u32_name.neo",
        "internal primitive-name check is missing",
    ),
    (
        "tests/corpus/method_not_a_type.neo",
        "method receiver type check is missing",
    ),
    (
        "tests/corpus/method_receiver_mismatch.neo",
        "method receiver type check is missing",
    ),
    (
        "tests/corpus/u32_literal_too_large.neo",
        "u32 literal range check is missing",
    ),
];

fn with_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(f)
        .expect("spawn worker")
        .join()
        .expect("worker");
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn load(relative: &str) -> Globals {
    let path = repo().join(relative);
    let program = neo::load::parse_file(path).expect("load Stage 1 source");
    let mut globals = new_globals().expect("prelude");
    elaborate_program(&mut globals, &program).expect("elaborate Stage 1 source");
    globals
}

/// The driver functions, with the leading `mod ...;` declarations removed
/// because `common::self_source()` already supplies those modules.
fn driver_tail() -> String {
    let text = fs::read_to_string(repo().join("stage1/driver.neo")).expect("read driver");
    let mut lines = text.lines();
    let mut out = String::new();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() || (trimmed.starts_with("mod ") && trimmed.ends_with(';')) {
            continue;
        }
        out.push_str(line);
        out.push('\n');
        for rest in lines {
            out.push_str(rest);
            out.push('\n');
        }
        return out;
    }
    out
}

fn run_component(component: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new("wasmtime")
        .current_dir(cwd)
        .arg("-W")
        .arg(format!("max-memory-size={}", MEMORY_MIB * 1024 * 1024))
        .arg("-W")
        .arg(format!("max-wasm-stack={STACK}"))
        .arg("--dir")
        .arg(".")
        .arg(component)
        .args(args)
        .output()
        .expect("run wasmtime")
}

fn splice(shell: &[u8], core: &[u8]) -> Vec<u8> {
    neo::codegen::splice_core_module(shell, core).expect("splice core into shell")
}

fn assert_valid(name: &str, path: &Path) {
    if Command::new("wasm-tools")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let out = Command::new("wasm-tools")
        .arg("validate")
        .arg(path)
        .output()
        .expect("run wasm-tools");
    assert!(
        out.status.success(),
        "{name} is not a valid module: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn compile(compiler: &Path, cwd: &Path, input: &str, output: &str) -> Output {
    let _ = fs::remove_file(cwd.join(output));
    run_component(compiler, cwd, &["build", input, "-o", output])
}

#[test]
#[ignore = "slow: builds S1, S2, and S3 and compiles the corpus"]
fn stage1_fixpoint_and_corpus_differential() {
    with_stack(|| {
        let dir = std::env::temp_dir().join(format!("neo-fixpoint-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");

        // Stage 1: the driver built by the native compiler.
        let globals = load("stage1/driver.neo");
        let s1 = dir.join("s1.wasm");
        neo::codegen::build_component(&globals, &s1).expect("build Stage 1");

        let source = format!("{}\n{}", common::self_source(), driver_tail());
        fs::write(dir.join("self.neo"), source.as_bytes()).expect("write self source");

        let out = compile(&s1, &dir, "self.neo", "s2.wasm");
        assert!(
            out.status.success(),
            "S1 failed to compile its own source: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let s2 = fs::read(dir.join("s2.wasm")).expect("read S2");
        assert!(s2.starts_with(b"\0asm"), "S2 is not a wasm module");
        assert_valid("S2", &dir.join("s2.wasm"));

        // Stage 2: S2 compiles the same source, producing S3.
        let shell = fs::read(repo().join("crates/neo-codegen/src/component_shell.wasm"))
            .expect("read component shell");
        let s2_component = splice(&shell, &s2);
        fs::write(dir.join("s2.component.wasm"), &s2_component).expect("write S2 component");
        let out = compile(&dir.join("s2.component.wasm"), &dir, "self.neo", "s3.wasm");
        assert!(
            out.status.success(),
            "S2 failed to compile its own source: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let s3 = fs::read(dir.join("s3.wasm")).expect("read S3");
        assert_valid("S3", &dir.join("s3.wasm"));
        assert_eq!(s2, s3, "S2 and S3 are not byte-identical");
        let s3_component = splice(&shell, &s3);
        fs::write(dir.join("s3.component.wasm"), &s3_component).expect("write S3 component");

        // The self-hosted CLI must report a missing input as a failure.
        let missing = run_component(&dir.join("s2.component.wasm"), &dir, &["missing.neo"]);
        assert_eq!(
            missing.status.code(),
            Some(1),
            "S2 should exit 1 when the input file is missing"
        );

        // Run a program through S2 and check that it executes.
        fs::write(
            dir.join("hello.neo"),
            "fn main(): IO[U32] { IO::pure(5u32) }\n",
        )
        .expect("write hello");
        let out = compile(
            &dir.join("s2.component.wasm"),
            &dir,
            "hello.neo",
            "hello.wasm",
        );
        assert!(
            out.status.success(),
            "S2 failed to compile hello.neo: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let hello_core = fs::read(dir.join("hello.wasm")).expect("read hello module");
        assert_valid("hello", &dir.join("hello.wasm"));
        let hello = dir.join("hello.component.wasm");
        fs::write(&hello, splice(&shell, &hello_core)).expect("write hello component");
        let out = Command::new("wasmtime")
            .current_dir(&dir)
            .arg(&hello)
            .output()
            .expect("run hello component");
        assert_eq!(out.status.code(), Some(5), "hello should exit 5");

        // Corpus differential: S2 and S3 must agree on acceptance and produce
        // identical cores for accepted programs. Programs listed in
        // KNOWN_GAPS are expected to disagree until their feature lands.
        let golden = fs::read_to_string(repo().join("tests/corpus.txt")).expect("read corpus");
        let mut supported = 0usize;
        let mut gaps: Vec<String> = Vec::new();
        for line in golden.lines() {
            let mut fields = line.split('\t');
            let Some(relative) = fields.next() else {
                continue;
            };
            let Some(verdict) = fields.next() else {
                continue;
            };
            let source = fs::read(repo().join(relative))
                .unwrap_or_else(|e| panic!("read corpus file {relative}: {e}"));
            fs::write(dir.join("corpus.neo"), &source).expect("write corpus source");

            let s2_run = compile(
                &dir.join("s2.component.wasm"),
                &dir,
                "corpus.neo",
                "corpus.s2.wasm",
            );
            let s3_run = compile(
                &dir.join("s3.component.wasm"),
                &dir,
                "corpus.neo",
                "corpus.s3.wasm",
            );

            let expected_ok = match verdict {
                "ok" => true,
                "reject" => false,
                other => panic!("{relative}: unknown corpus verdict {other:?}"),
            };
            if s2_run.status.success() != expected_ok {
                gaps.push(relative.to_string());
                continue;
            }

            assert!(
                s3_run.status.success() == expected_ok,
                "S3 disagrees with S2 on {relative}"
            );
            if expected_ok {
                let a = fs::read(dir.join("corpus.s2.wasm"))
                    .unwrap_or_else(|e| panic!("read S2 core for {relative}: {e}"));
                let b = fs::read(dir.join("corpus.s3.wasm"))
                    .unwrap_or_else(|e| panic!("read S3 core for {relative}: {e}"));
                assert_eq!(a, b, "S2 and S3 disagree on {relative}");
                assert_valid(relative, &dir.join("corpus.s2.wasm"));
                supported += 1;
            }
        }

        let unexpected: Vec<&str> = gaps
            .iter()
            .map(String::as_str)
            .filter(|path| !KNOWN_GAPS.iter().any(|(known, _)| known == path))
            .collect();
        assert!(
            unexpected.is_empty(),
            "new corpus mismatches: {unexpected:?}"
        );
        let fixed: Vec<&str> = KNOWN_GAPS
            .iter()
            .map(|(path, _)| *path)
            .filter(|path| !gaps.iter().any(|gap| gap.as_str() == *path))
            .collect();
        assert!(
            fixed.is_empty(),
            "corpus gaps now pass; remove them from KNOWN_GAPS: {fixed:?}"
        );
        assert!(supported > 0, "no supported corpus programs");

        if let Some(out) = std::env::var_os("NEO_FIXPOINT_OUT") {
            let out = PathBuf::from(out);
            fs::create_dir_all(&out).expect("create artifact directory");
            for name in [
                "s2.wasm",
                "s3.wasm",
                "s2.component.wasm",
                "s3.component.wasm",
            ] {
                fs::copy(dir.join(name), out.join(name)).expect("copy artifact");
            }
        }
        let _ = fs::remove_dir_all(&dir);
    });
}

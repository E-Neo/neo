//! Stage 1 kernel slice: evaluation and quoting in Neo.

#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;
use std::process::Command;

use neo::core::{PrimLit, const_};
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::{eval, force};
use neo::host::{StdioHost, run_action};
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

fn globals() -> Globals {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1/tests_main.neo");
    let program = neo::load::parse_file(path).expect("load Stage 1 kernel");
    let mut globals = new_globals().expect("prelude");
    elaborate_program(&mut globals, &program).expect("elaborate Stage 1 kernel");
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

#[test]
fn kernel_slices_pass() {
    with_stack(|| {
        let globals = globals();
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_identity"),
            1
        );
        assert_eq!(u32_of(&globals, "tests::kernel_checks::eval::demo_pi"), 1);
        assert_eq!(u32_of(&globals, "tests::kernel_checks::eval::demo_list"), 1);
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_unbound"),
            1
        );
        assert_eq!(u32_of(&globals, "tests::kernel_checks::eval::demo_fuel"), 1);
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_conv_alpha"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_conv_diff"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_check_identity"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_check_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_infer_pi"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_infer_app"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_infer_ind_bool"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_infer_ctor_bool"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_check_ctor_bool"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_match_eval"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_match_check"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_match_missing"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_match_arity"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_eq_check"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_eq_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_j_eval"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_j_check"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_j_stuck_eval"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_j_stuck_conv"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::eval::demo_j_stuck_conv_diff"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_positive_bool"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_negative_positivity"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_nested_positivity"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_show_type"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_show_lambda"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_show_pi"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_show_app"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_termination_good"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_termination_loop"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_termination_succ"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_infer_match"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_infer_j"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_refine_skip_impossible"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_refine_ignore_bad_impossible"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_refine_missing_possible"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_refine_vec_nil_possible"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_refine_vec_cons_possible"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_refine_vec_missing_cons"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_refine_vec_ignore_bad_impossible"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_refine_vec_non_refinable"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_refine_cyclic"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_u32_literal"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_u32_add_eval"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_u32_add_check"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_u32_type"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_u32_div_zero"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_u32_lt"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_string_type"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::eval::demo_str_length_check"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_bytes_get_check"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::eval::demo_unknown_prim_ty"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_global_fn_check"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_extern_check"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_io_pure_check"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_io_type"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_io_bind_check"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::kernel_checks::check::demo_refine_maybe"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::kernel_checks::check::demo_check_maybe_match"
            ),
            1
        );
    });
}

const VEC_PRELUDE: &str = r#"
enum Vec[A: Type, n: Nat] {
  Vnil : Vec[A, Zero]
  Vcons(m: Nat, x: A, xs: Vec[A, m]) : Vec[A, Succ(m)]
}
"#;

fn stage0_accepts(src: &str) -> bool {
    let mut globals = new_globals().expect("prelude");
    let ast = match neo::parser::parse_source(src) {
        Ok(ast) => ast,
        Err(_) => return false,
    };
    elaborate_program(&mut globals, &ast).is_ok()
}

#[test]
fn m9_refinement_matches_stage0() {
    let vec = VEC_PRELUDE;
    let cases = [
        (
            "vec_nil_possible",
            format!(
                "{vec}
fn f[T: Type](v: Vec[T, Zero]): Nat {{
  match v {{
    Vnil => Zero
  }}
}}"
            ),
            "tests::kernel_checks::check::demo_refine_vec_nil_possible",
        ),
        (
            "vec_cons_possible",
            format!(
                "{vec}
fn f[T: Type](v: Vec[T, Succ(Zero)]): T {{
  match v {{
    Vcons(m, x, xs) => x
  }}
}}"
            ),
            "tests::kernel_checks::check::demo_refine_vec_cons_possible",
        ),
        (
            "vec_missing_cons",
            format!(
                "{vec}
fn f[T: Type](v: Vec[T, Zero]): Nat {{
  match v {{
    Vcons(m, x, xs) => Zero
  }}
}}"
            ),
            "tests::kernel_checks::check::demo_accept_refine_vec_missing_cons",
        ),
        (
            "vec_ignore_bad_impossible",
            format!(
                "{vec}
fn f[T: Type](v: Vec[T, Zero]): Nat {{
  match v {{
    Vnil => Zero
    Vcons(m, x, xs) => True
  }}
}}"
            ),
            "tests::kernel_checks::check::demo_refine_vec_ignore_bad_impossible",
        ),
        (
            "vec_non_refinable",
            format!(
                "{vec}
fn pred(n: Nat): Nat {{
  match n {{
    Zero => Zero
    Succ(k) => k
  }}
}}

fn f[T: Type, n: Nat](v: Vec[T, pred(n)]): Nat {{
  match v {{
    Vnil => Zero
    Vcons(m, x, xs) => Zero
  }}
}}"
            ),
            "tests::kernel_checks::check::demo_accept_refine_vec_non_refinable",
        ),
        (
            "cyclic",
            r#"
enum PairIdx[a: Nat, b: Nat] {
  C(m: Nat) : PairIdx[m, Succ(m)]
}

fn f[n: Nat](x: PairIdx[Succ(n), n]): Nat {
  match x {
    C(m) => Zero
  }
}
"#
            .to_string(),
            "tests::kernel_checks::check::demo_accept_refine_cyclic",
        ),
    ];
    with_stack(move || {
        let globals = globals();
        for (name, src, demo) in &cases {
            let stage0 = stage0_accepts(src);
            let stage1 = u32_of(&globals, demo) == 1;
            assert_eq!(
                stage1, stage0,
                "refinement verdict differs for `{name}`: stage0 accepted = {stage0}, stage1 demo = {demo}"
            );
        }
    });
}

#[test]
fn primitive_and_io_acceptance_matches_stage0() {
    let cases = [
        (
            "u32_add",
            "fn f(): U32 { 1u32 + 2u32 }",
            "tests::kernel_checks::check::demo_u32_add_check",
        ),
        (
            "u32_div_zero",
            "fn f(): U32 { 1u32 / 0u32 }",
            "tests::kernel_checks::eval::demo_u32_div_zero",
        ),
        (
            "u32_lt",
            "fn f(): Bool { 1u32 < 2u32 }",
            "tests::kernel_checks::eval::demo_u32_lt",
        ),
        (
            "str_length",
            "fn f(): U32 { \"abc\".length() }",
            "tests::kernel_checks::eval::demo_str_length_check",
        ),
        (
            "bytes_get",
            "fn f(): U32 { b\"abc\".get(0u32) }",
            "tests::kernel_checks::eval::demo_bytes_get_check",
        ),
        (
            "global_fn",
            "fn id(x: U32): U32 { x }\nfn f(): U32 { id(3u32) }",
            "tests::kernel_checks::check::demo_global_fn_check",
        ),
        (
            "io_pure",
            "fn f(): IO[U32] { IO::pure(1u32) }",
            "tests::kernel_checks::check::demo_io_pure_check",
        ),
    ];
    with_stack(move || {
        let globals = globals();
        for (name, src, demo) in cases {
            let stage0 = stage0_accepts(src);
            let stage1 = u32_of(&globals, demo) == 1;
            assert_eq!(
                stage1, stage0,
                "primitive acceptance differs for `{name}`: stage0 = {stage0}, stage1 demo = {demo}"
            );
        }
    });
}

#[test]
fn pool_component_runs() {
    with_stack(|| {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1/kernel/pool_probe.neo");
        let program = neo::load::parse_file(path).expect("load pool probe");
        let mut globals = new_globals().expect("prelude");
        elaborate_program(&mut globals, &program).expect("elaborate pool probe");

        let wasm = std::env::temp_dir().join(format!("neo-pool-{}.wasm", std::process::id()));
        neo::codegen::build_component(&globals, &wasm).expect("build pool component");
        let out = Command::new("wasmtime")
            .arg(&wasm)
            .output()
            .expect("run wasmtime");
        let _ = std::fs::remove_file(&wasm);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "");
        assert_eq!(out.status.code(), Some(1));
    });
}

#[test]
fn pool_eval_component_runs() {
    with_stack(|| {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1/kernel/pool_eval_probe.neo");
        let program = neo::load::parse_file(path).expect("load pool eval probe");
        let mut globals = new_globals().expect("prelude");
        elaborate_program(&mut globals, &program).expect("elaborate pool eval probe");

        let wasm = std::env::temp_dir().join(format!("neo-pool-eval-{}.wasm", std::process::id()));
        neo::codegen::build_component(&globals, &wasm).expect("build pool eval component");
        let out = Command::new("wasmtime")
            .arg(&wasm)
            .output()
            .expect("run wasmtime");
        let _ = std::fs::remove_file(&wasm);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "");
        assert_eq!(out.status.code(), Some(1));
    });
}

#[test]
fn kernel_main_runs() {
    with_stack(|| {
        let globals = globals();
        let action = force(&globals, eval(&globals, &Vec::new(), &const_("main")));
        let value = force(
            &globals,
            run_action(&globals, &mut StdioHost, &action).expect("run kernel main"),
        );
        assert!(matches!(&*value, Val::PrimLit(PrimLit::U32(60))));
    });
}

#[test]
fn kernel_component_runs() {
    with_stack(|| {
        let globals = globals();
        let path =
            std::env::temp_dir().join(format!("neo-stage1-kernel-{}.wasm", std::process::id()));
        neo::codegen::build_component(&globals, &path).expect("build kernel component");
        let out = Command::new("wasmtime")
            .arg(&path)
            .output()
            .expect("run wasmtime");
        let _ = std::fs::remove_file(&path);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "");
        assert_eq!(out.status.code(), Some(60));
    });
}

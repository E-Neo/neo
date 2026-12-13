//! Ownership metadata must survive elaboration so the Wasm backend can decide
//! destruction. Parameters are owned by default; `&` and `&mut` are borrows.

use neo::elab::elaborate_program;
use neo::env::Ownership;
use neo::parser::parse_source;
use neo::prelude::new_globals;

#[test]
fn parameter_modes_reach_globals() {
    let mut globals = new_globals().expect("prelude");
    let ast = parse_source("fn f(a: U32, b: &U32, c: &mut U32): U32 {\n  a\n}\n").expect("parse");
    elaborate_program(&mut globals, &ast).expect("elaborate");
    let modes = globals.get_fn_modes("f").expect("modes");
    assert_eq!(
        modes,
        &[
            Ownership::Owned,
            Ownership::Borrowed,
            Ownership::MutBorrowed
        ]
    );
}

#[test]
#[ignore = "diagnostic: ownership report over the compiler source"]
fn ownership_report() {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(ownership_report_inner)
        .expect("spawn")
        .join()
        .expect("worker");
}

fn ownership_report_inner() {
    use std::path::PathBuf;

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("stage1/driver.neo");
    let ast = neo::load::parse_file(path).expect("load");
    let mut globals = neo::prelude::new_globals().expect("prelude");
    neo::elab::elaborate_program(&mut globals, &ast).expect("elaborate");
    let report = neo::ownership::analyze(&globals);
    eprintln!(
        "use_after_move={} reuse_sites={}",
        report.use_after_move.len(),
        report.reuse_sites.len()
    );
    for line in report.use_after_move.iter().take(10) {
        eprintln!("UAM {line}");
    }
    for line in report.reuse_sites.iter().take(10) {
        eprintln!("REUSE {line}");
    }
}

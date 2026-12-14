use crate::elab::elaborate_prelude;
use crate::env::Globals;
use crate::parser::parse_source;
use crate::surface::Program;
use neo_common::error::Result;

/// The Stage 0 prelude, split into files and embedded into the compiler.
pub const PRELUDE_FILES: &[&str] = &[
    include_str!("prelude/core.neo"),
    include_str!("prelude/stdlib.neo"),
    include_str!("prelude/host.neo"),
];

/// Parse and merge the embedded prelude files into one root program.
pub fn prelude_program() -> Result<Program> {
    let mut items = Vec::new();
    for source in PRELUDE_FILES {
        items.extend(parse_source(source)?.items);
    }
    Ok(Program {
        items,
        files: Vec::new(),
    })
}

/// Install the prelude declarations into a fresh global environment.
pub fn install(globals: &mut Globals) -> Result<()> {
    let program = prelude_program()?;
    elaborate_prelude(globals, &program)
}

pub fn new_globals() -> Result<Globals> {
    let mut globals = Globals::new();
    install_vec_builtin(&mut globals);
    install_array_builtin(&mut globals);
    install(&mut globals)?;
    Ok(globals)
}

/// `Array[T, n]` is a fixed-length primitive: the runtime length always
/// matches the type index `n`, so its values reuse the growable vector layout.
fn install_array_builtin(globals: &mut Globals) {
    use std::rc::Rc;

    use crate::core::Tm;
    use crate::env::{EnumInfo, Sort};

    globals.enums.insert(
        "Array".to_string(),
        EnumInfo {
            name: "Array".to_string(),
            param_names: vec!["T".to_string(), "n".to_string()],
            param_tys: vec![
                Rc::new(Tm::Type(0)),
                Rc::new(Tm::Ind("Nat".to_string(), Vec::new())),
            ],
            sort: Sort::Type(0),
            ctors: Vec::new(),
            prop_eliminable: false,
        },
    );
}

/// `Vec[T]` is a builtin type former backed by primitive operations; its
/// values are contiguous vectors produced by `vec_from_list`.
fn install_vec_builtin(globals: &mut Globals) {
    use std::rc::Rc;

    use crate::core::Tm;
    use crate::env::{EnumInfo, Sort};

    globals.enums.insert(
        "Vec".to_string(),
        EnumInfo {
            name: "Vec".to_string(),
            param_names: vec!["T".to_string()],
            param_tys: vec![Rc::new(Tm::Type(0))],
            sort: Sort::Type(0),
            ctors: Vec::new(),
            prop_eliminable: false,
        },
    );
}

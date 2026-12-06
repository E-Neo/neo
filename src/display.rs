//! Rendering evaluated values for the REPL and the test harness.
//!
//! The compiler never prints `main`'s value; programs write output through
//! `stdout::write` / `stderr::write`. This module only serves interactive
//! display and tests that inspect a program's result value.

use crate::core::PrimLit;
use crate::env::Globals;
use crate::eval::force;
use crate::pretty::show_val;
use crate::value::{V, Val};

/// Reduce a value to weak head normal form, unfolding chains of zero-argument
/// calls such as `main` calling a helper.
pub fn whnf(globals: &Globals, v: V) -> V {
    let mut current = force(globals, v);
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

/// Render a fully evaluated value using the surface constructor names.
pub fn print_value(globals: &Globals, v: &V) -> Option<String> {
    let v = whnf(globals, v.clone());
    match &*v {
        Val::Ind(name, _) if name == "Nat" => Some(show_val(globals, 0, &v)),
        Val::Ctor(enum_name, index, args) => {
            if enum_name == "Nat" {
                return Some(show_val(globals, 0, &v));
            }
            let info = globals.get_enum(enum_name)?;
            let ctor = info.ctors.get(*index)?;
            let fields = &args[ctor.num_params.min(args.len())..];
            let mut out = ctor.name.clone();
            if !fields.is_empty() {
                let mut parts = Vec::new();
                for f in fields {
                    parts.push(print_value(globals, f)?);
                }
                out.push('(');
                out.push_str(&parts.join(", "));
                out.push(')');
            }
            Some(out)
        }
        Val::Type(u) => Some(format!("Type {}", u)),
        Val::Prop => Some("Prop".to_string()),
        Val::PrimTy(t) => Some(t.name().to_string()),
        Val::PrimLit(PrimLit::U32(n)) => Some(n.to_string()),
        Val::PrimLit(PrimLit::Str(bytes)) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Val::PrimLit(PrimLit::Bytes(_)) => Some(show_val(globals, 0, &v)),
        Val::Io(_) => Some(show_val(globals, 0, &v)),
        // Actions are not run by the REPL, so they have no printable value.
        Val::Action(_) => Some("<io>".to_string()),
        _ => None,
    }
}

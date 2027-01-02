//! Ownership analysis over elaborated core terms.
//!
//! This is the diagnostic precursor to strict ownership: it classifies binders
//! (atoms are unrestricted, everything else is linear), follows application
//! modes from `GlobalDef::Fn`, and reports use-after-move plus reused linear
//! bindings. It does not reject programs yet; it produces the report that
//! drives the borrow/move rewrite.

use crate::core::{PrimTy, RcTm, Tm};
use crate::env::{GlobalDef, Globals, Ownership};

#[derive(Default, Debug)]
pub struct Report {
    pub use_after_move: Vec<String>,
    pub reuse_sites: Vec<String>,
}

#[derive(Clone, Debug)]
struct Binding {
    name: String,
    atom: bool,
    moved: bool,
}

fn is_atom(dom: &RcTm) -> bool {
    match &**dom {
        Tm::PrimTy(PrimTy::U32 | PrimTy::F32 | PrimTy::F64) => true,
        Tm::Type(_) | Tm::Prop => true,
        Tm::Ind(name, _) => name == "Bool" || name == "Unit",
        _ => false,
    }
}

fn flatten<'a>(tm: &'a RcTm, args: &mut Vec<&'a RcTm>) -> &'a RcTm {
    match &**tm {
        Tm::App(f, a) => {
            let head = flatten(f, args);
            args.push(a);
            head
        }
        _ => tm,
    }
}

fn arg_is_owned(globals: &Globals, head: &str, index: usize, total: usize) -> bool {
    match globals.defs.get(head) {
        Some(GlobalDef::Ctor { .. }) => true,
        Some(GlobalDef::Fn { modes, .. }) => {
            let skip = total.saturating_sub(modes.len());
            if index < skip {
                false
            } else {
                modes
                    .get(index - skip)
                    .map(|m| *m == Ownership::Owned)
                    .unwrap_or(true)
            }
        }
        _ => true,
    }
}

pub fn analyze(globals: &Globals) -> Report {
    let mut report = Report::default();
    for (name, def) in &globals.defs {
        if let GlobalDef::Fn {
            body: Some(body), ..
        } = def
        {
            let mut env = Vec::new();
            walk(globals, body, &mut env, false, name, &mut report);
        }
    }
    report
}

fn walk(
    globals: &Globals,
    tm: &RcTm,
    env: &mut Vec<Binding>,
    owned: bool,
    fname: &str,
    report: &mut Report,
) {
    match &**tm {
        Tm::Var(i) => {
            let Some(binding) = env.iter_mut().rev().nth(*i) else {
                return;
            };
            if binding.atom {
                return;
            }
            if binding.moved {
                report
                    .use_after_move
                    .push(format!("{fname}: use-after-move `{}`", binding.name));
                return;
            }
            if owned {
                binding.moved = true;
            } else {
                report
                    .reuse_sites
                    .push(format!("{fname}: reused linear `{}`", binding.name));
            }
        }
        Tm::App(..) => {
            let mut args = Vec::new();
            let head = flatten(tm, &mut args);
            if let Tm::Lam { dom, body, .. } = &**head
                && args.len() == 1
            {
                walk(globals, args[0], env, true, fname, report);
                env.push(Binding {
                    name: "_let".to_string(),
                    atom: is_atom(dom),
                    moved: false,
                });
                walk(globals, body, env, owned, fname, report);
                env.pop();
                return;
            }
            match &**head {
                Tm::Const(name) => {
                    for (i, arg) in args.iter().enumerate() {
                        let arg_owned = arg_is_owned(globals, name, i, args.len());
                        walk(globals, arg, env, arg_owned, fname, report);
                    }
                }
                _ => {
                    walk(globals, head, env, false, fname, report);
                    for arg in args {
                        walk(globals, arg, env, true, fname, report);
                    }
                }
            }
        }
        Tm::Lam { dom, body, .. } => {
            env.push(Binding {
                name: "_lam".to_string(),
                atom: is_atom(dom),
                moved: false,
            });
            walk(globals, body, env, owned, fname, report);
            env.pop();
        }
        Tm::Pi { dom, cod, .. } => {
            walk(globals, dom, env, false, fname, report);
            env.push(Binding {
                name: "_ty".to_string(),
                atom: true,
                moved: false,
            });
            walk(globals, cod, env, false, fname, report);
            env.pop();
        }
        Tm::Match {
            motive,
            scrut,
            branches,
        } => {
            walk(globals, motive, env, false, fname, report);
            walk(globals, scrut, env, true, fname, report);
            for branch in branches {
                let base = env.len();
                for _ in 0..branch.binders {
                    env.push(Binding {
                        name: "_field".to_string(),
                        atom: false,
                        moved: false,
                    });
                }
                walk(globals, &branch.body, env, owned, fname, report);
                env.truncate(base);
            }
        }
        Tm::Eq(a, b, c) => {
            walk(globals, a, env, false, fname, report);
            walk(globals, b, env, false, fname, report);
            walk(globals, c, env, false, fname, report);
        }
        Tm::Refl(v) => walk(globals, v, env, owned, fname, report),
        Tm::J { .. } => {}
        Tm::Ind(_, args) | Tm::Ctor(_, _, args) | Tm::PrimOp(_, args) => {
            for arg in args {
                walk(globals, arg, env, false, fname, report);
            }
        }
        Tm::TupTy(items) | Tm::Tup(items) => {
            for item in items {
                walk(globals, item, env, false, fname, report);
            }
        }
        Tm::Proj(scrut, _) => walk(globals, scrut, env, false, fname, report),
        Tm::Io(t) => walk(globals, t, env, false, fname, report),
        Tm::IoPure(v) => walk(globals, v, env, owned, fname, report),
        Tm::IoBind { m, k } => {
            walk(globals, m, env, false, fname, report);
            walk(globals, k, env, false, fname, report);
        }
        Tm::Extern { args, .. } => {
            for arg in args {
                walk(globals, arg, env, false, fname, report);
            }
        }
        Tm::Const(_)
        | Tm::Type(_)
        | Tm::Prop
        | Tm::PrimTy(_)
        | Tm::PrimLit(_)
        | Tm::NatLit(_)
        | Tm::VecLit(_) => {}
    }
}

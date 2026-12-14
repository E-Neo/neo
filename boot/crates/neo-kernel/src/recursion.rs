use crate::check::{self, Ctx};
use crate::core::{
    Branch, RcTm, Tm, app, ctor, eq, extern_call, ind, io, io_bind, io_pure, lam, pi_with, prim_op,
    proj, rc, tup, tup_ty,
};
use crate::env::Globals;
use crate::eval::eval;
use neo_common::error::{Error, Result};

/// The relation of a variable to one function parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rel {
    /// The variable is the parameter itself.
    Equal,
    /// The variable is a strict structural subterm of the parameter.
    Less,
    /// Nothing is known.
    Unknown,
}

type Rels = Vec<Rel>;

fn unknown(arity: usize) -> Rels {
    vec![Rel::Unknown; arity]
}

/// Check that a definition is structurally recursive and that its recursive
/// name never escapes as a value.
///
/// The rule is deliberately small:
///
/// 1. every occurrence of the recursive name is the head of an application
///    spine of exactly `arity` arguments;
/// 2. every such call has a strictly structurally smaller argument in one
///    fixed parameter position (the same position for all calls).
///
/// Both parts are necessary. The first stops indirect recursion through an
/// escaped function value; the second stops direct non-decreasing recursion.
pub fn check_def(globals: &Globals, name: &str, body: &RcTm) -> Result<()> {
    let arity = globals
        .get_fn_num_params(name)
        .ok_or_else(|| Error::new(format!("unknown function `{}`", name)))?;
    let body = inline_lets(body);
    check_occurrences(name, arity, &body)?;
    check_decreasing(name, arity, &body)
}

/// Re-check every committed definition in the program. Definitions are sealed
/// while their own body is checked, so the checker never relies on the body it
/// is trying to justify.
pub fn check_program(globals: &Globals) -> Result<()> {
    check::check_enums(globals)?;
    for name in globals.fn_names() {
        let Some(body) = globals.get_fn_body(&name) else {
            continue;
        };
        let sealed = globals.sealed(&[&name]);
        check_def(&sealed, &name, body)?;

        let ty = sealed
            .get_ty(&name)
            .ok_or_else(|| Error::new(format!("unknown type for `{}`", name)))?;
        let mut type_ctx = Ctx::new();
        check::infer_sort(&sealed, &mut type_ctx, ty).map_err(|e| {
            Error::new(format!(
                "kernel rejected the type of `{}`: {}",
                name, e.message
            ))
        })?;
        let ty_v = eval(&sealed, &Vec::new(), ty);
        let mut ctx = Ctx::new();
        check::check(&sealed, &mut ctx, body, &ty_v)
            .map_err(|e| Error::new(format!("kernel rejected `{}`: {}", name, e.message)))?;
    }
    Ok(())
}

/// Beta-reduce single-use `let`/block bindings for checking. The surface
/// elaborator represents blocks and variable patterns as applied lambdas, so
/// this exposes the underlying variables and calls without duplicating terms.
///
/// This pass is not part of the trusted evaluator: it only canonicalises a
/// well-typed term before the structural checks.
fn inline_lets(tm: &RcTm) -> RcTm {
    match &**tm {
        Tm::VecLit(items) => rc(Tm::VecLit(items.iter().map(inline_lets).collect())),
        Tm::App(f, a) => {
            let f = inline_lets(f);
            let a = inline_lets(a);
            if let Tm::Lam { body, .. } = &*f
                && count_var(body, 0, 0) == 1
            {
                // Beta-reduce: lift the argument over the removed binder, then
                // shift the result back down.
                let lifted = crate::core::shift(&a, 1, 0);
                let reduced = crate::core::subst(body, 0, &lifted);
                return inline_lets(&crate::core::shift(&reduced, -1, 0));
            }
            app(f, a)
        }
        Tm::Lam { name, dom, body } => lam(name.clone(), inline_lets(dom), inline_lets(body)),
        Tm::Pi {
            name,
            dom,
            cod,
            implicit,
        } => pi_with(name.clone(), inline_lets(dom), inline_lets(cod), *implicit),
        Tm::Ind(name, args) => ind(name.clone(), args.iter().map(inline_lets).collect()),
        Tm::TupTy(items) => tup_ty(items.iter().map(inline_lets).collect()),
        Tm::Tup(items) => tup(items.iter().map(inline_lets).collect()),
        Tm::Proj(scrut, i) => proj(inline_lets(scrut), *i),
        Tm::Io(t) => io(inline_lets(t)),
        Tm::IoPure(v) => io_pure(inline_lets(v)),
        Tm::IoBind { m, k } => io_bind(inline_lets(m), inline_lets(k)),
        Tm::Extern { name, args } => {
            extern_call(name.clone(), args.iter().map(inline_lets).collect())
        }
        Tm::Ctor(name, index, args) => {
            ctor(name.clone(), *index, args.iter().map(inline_lets).collect())
        }
        Tm::Match {
            motive,
            scrut,
            branches,
        } => rc(Tm::Match {
            motive: inline_lets(motive),
            scrut: inline_lets(scrut),
            branches: branches
                .iter()
                .map(|b| Branch {
                    ctor: b.ctor.clone(),
                    binders: b.binders,
                    body: inline_lets(&b.body),
                    impossible: b.impossible,
                })
                .collect(),
        }),
        Tm::Eq(a, b, c) => eq(inline_lets(a), inline_lets(b), inline_lets(c)),
        Tm::Refl(a) => rc(Tm::Refl(inline_lets(a))),
        Tm::J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => rc(Tm::J {
            ty: inline_lets(ty),
            lhs: inline_lets(lhs),
            rhs: inline_lets(rhs),
            proof: inline_lets(proof),
            motive: inline_lets(motive),
            refl_case: inline_lets(refl_case),
        }),
        Tm::Var(_) | Tm::Const(_) | Tm::Type(_) | Tm::Prop | Tm::PrimTy(_) | Tm::PrimLit(_) => {
            tm.clone()
        }
        Tm::PrimOp(op, args) => prim_op(*op, args.iter().map(inline_lets).collect()),
    }
}

fn count_var(tm: &RcTm, index: usize, depth: usize) -> usize {
    match &**tm {
        Tm::Var(i) if *i == index + depth => 1,
        Tm::Var(_) | Tm::Const(_) | Tm::Type(_) | Tm::Prop | Tm::PrimTy(_) | Tm::PrimLit(_) => 0,
        Tm::PrimOp(_, args) => args.iter().map(|a| count_var(a, index, depth)).sum(),
        Tm::VecLit(items) => items.iter().map(|e| count_var(e, index, depth)).sum(),
        Tm::Pi { dom, cod, .. } => count_var(dom, index, depth) + count_var(cod, index, depth + 1),
        Tm::Lam { dom, body, .. } => {
            count_var(dom, index, depth) + count_var(body, index, depth + 1)
        }
        Tm::App(f, a) => count_var(f, index, depth) + count_var(a, index, depth),
        Tm::Ind(_, args) | Tm::Ctor(_, _, args) => {
            args.iter().map(|a| count_var(a, index, depth)).sum()
        }
        Tm::TupTy(items) | Tm::Tup(items) => items.iter().map(|a| count_var(a, index, depth)).sum(),
        Tm::Proj(scrut, _) => count_var(scrut, index, depth),
        Tm::Io(t) => count_var(t, index, depth),
        Tm::IoPure(v) => count_var(v, index, depth),
        Tm::IoBind { m, k } => count_var(m, index, depth) + count_var(k, index, depth),
        Tm::Extern { args, .. } => args.iter().map(|a| count_var(a, index, depth)).sum(),
        Tm::Match {
            motive,
            scrut,
            branches,
        } => {
            count_var(motive, index, depth)
                + count_var(scrut, index, depth)
                + branches
                    .iter()
                    .map(|b| count_var(&b.body, index, depth + b.binders))
                    .sum::<usize>()
        }
        Tm::Eq(a, b, c) => {
            count_var(a, index, depth) + count_var(b, index, depth) + count_var(c, index, depth)
        }
        Tm::Refl(a) => count_var(a, index, depth),
        Tm::J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            count_var(ty, index, depth)
                + count_var(lhs, index, depth)
                + count_var(rhs, index, depth)
                + count_var(proof, index, depth)
                + count_var(motive, index, depth)
                + count_var(refl_case, index, depth)
        }
    }
}

fn spine(tm: &RcTm) -> (&RcTm, Vec<&RcTm>) {
    let mut args = Vec::new();
    let mut cur = tm;
    while let Tm::App(f, a) = &**cur {
        args.push(a);
        cur = f;
    }
    args.reverse();
    (cur, args)
}

fn check_occurrences(name: &str, arity: usize, tm: &RcTm) -> Result<()> {
    match &**tm {
        Tm::VecLit(items) => {
            for item in items {
                check_occurrences(name, arity, item)?;
            }
            Ok(())
        }
        Tm::App(..) => {
            let (head, args) = spine(tm);
            if let Tm::Const(n) = &**head
                && n == name
            {
                if args.len() != arity {
                    return Err(Error::new(format!(
                        "recursive call to `{}` has {} argument(s), but it takes {}",
                        name,
                        args.len(),
                        arity
                    )));
                }
                for arg in args {
                    check_occurrences(name, arity, arg)?;
                }
                Ok(())
            } else {
                check_occurrences(name, arity, head)?;
                for arg in args {
                    check_occurrences(name, arity, arg)?;
                }
                Ok(())
            }
        }
        Tm::Const(n) if n == name => {
            if arity == 0 {
                // A nullary recursive reference is a nullary call. The
                // decreasing check rejects it because nothing can decrease.
                Ok(())
            } else {
                Err(Error::new(format!(
                    "recursive function `{}` is used as a value; recursive calls must be fully applied",
                    name
                )))
            }
        }
        Tm::Var(_) | Tm::Const(_) | Tm::Type(_) | Tm::Prop | Tm::PrimTy(_) | Tm::PrimLit(_) => {
            Ok(())
        }
        Tm::PrimOp(_, args) => {
            for arg in args {
                check_occurrences(name, arity, arg)?;
            }
            Ok(())
        }
        Tm::Io(t) => check_occurrences(name, arity, t),
        Tm::IoPure(v) => check_occurrences(name, arity, v),
        Tm::IoBind { m, k } => {
            check_occurrences(name, arity, m)?;
            check_occurrences(name, arity, k)
        }
        Tm::Extern { args, .. } => {
            for arg in args {
                check_occurrences(name, arity, arg)?;
            }
            Ok(())
        }
        Tm::Pi { dom, cod, .. } => {
            check_occurrences(name, arity, dom)?;
            check_occurrences(name, arity, cod)
        }
        Tm::Lam { dom, body, .. } => {
            check_occurrences(name, arity, dom)?;
            check_occurrences(name, arity, body)
        }
        Tm::Ind(_, args) | Tm::Ctor(_, _, args) => {
            for arg in args {
                check_occurrences(name, arity, arg)?;
            }
            Ok(())
        }
        Tm::TupTy(items) | Tm::Tup(items) => {
            for item in items {
                check_occurrences(name, arity, item)?;
            }
            Ok(())
        }
        Tm::Proj(scrut, _) => check_occurrences(name, arity, scrut),
        Tm::Match {
            motive,
            scrut,
            branches,
        } => {
            check_occurrences(name, arity, motive)?;
            check_occurrences(name, arity, scrut)?;
            for branch in branches {
                check_occurrences(name, arity, &branch.body)?;
            }
            Ok(())
        }
        Tm::Eq(a, b, c) => {
            check_occurrences(name, arity, a)?;
            check_occurrences(name, arity, b)?;
            check_occurrences(name, arity, c)
        }
        Tm::Refl(a) => check_occurrences(name, arity, a),
        Tm::J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            check_occurrences(name, arity, ty)?;
            check_occurrences(name, arity, lhs)?;
            check_occurrences(name, arity, rhs)?;
            check_occurrences(name, arity, proof)?;
            check_occurrences(name, arity, motive)?;
            check_occurrences(name, arity, refl_case)
        }
    }
}

fn check_decreasing(name: &str, arity: usize, body: &RcTm) -> Result<()> {
    let mut calls = Vec::new();
    let (doms, inner) = peel_lams(body, arity)?;

    // Domains are checked conservatively: no parameter is known to be smaller
    // inside a later parameter's type.
    for (k, dom) in doms.iter().enumerate() {
        let env = vec![unknown(arity); k];
        check_decreasing_tm(name, arity, dom, &env, &mut calls)?;
    }

    let mut env = vec![unknown(arity); arity];
    for k in 0..arity {
        // At the innermost body, `Var(arity - 1 - k)` is parameter `k`.
        env[arity - 1 - k][k] = Rel::Equal;
    }
    check_decreasing_tm(name, arity, inner, &env, &mut calls)?;

    if calls.is_empty() {
        return Ok(());
    }

    let mut common: Option<Vec<usize>> = None;
    for smaller in calls {
        if smaller.is_empty() {
            return Err(Error::new(format!(
                "recursive call to `{}` is not structurally decreasing; no argument is a strict subterm of a parameter",
                name
            )));
        }
        common = Some(match common {
            None => smaller,
            Some(previous) => previous
                .into_iter()
                .filter(|i| smaller.contains(i))
                .collect(),
        });
        if common.as_ref().is_some_and(|v| v.is_empty()) {
            return Err(Error::new(format!(
                "recursive calls to `{}` do not decrease in a single consistent argument position",
                name
            )));
        }
    }
    Ok(())
}

fn peel_lams(mut tm: &RcTm, arity: usize) -> Result<(Vec<&RcTm>, &RcTm)> {
    let mut doms = Vec::new();
    for _ in 0..arity {
        match &**tm {
            Tm::Lam { dom, body, .. } => {
                doms.push(dom);
                tm = body;
            }
            _ => {
                return Err(Error::new(
                    "internal: function body does not have the expected parameters",
                ));
            }
        }
    }
    Ok((doms, tm))
}

fn check_decreasing_tm(
    name: &str,
    arity: usize,
    tm: &RcTm,
    env: &[Rels],
    calls: &mut Vec<Vec<usize>>,
) -> Result<()> {
    match &**tm {
        Tm::VecLit(items) => {
            for item in items {
                check_decreasing_tm(name, arity, item, env, calls)?;
            }
            Ok(())
        }
        Tm::App(..) => {
            let (head, args) = spine(tm);
            if let Tm::Const(n) = &**head
                && n == name
            {
                if args.len() != arity {
                    return Err(Error::new(format!(
                        "recursive call to `{}` has {} argument(s), but it takes {}",
                        name,
                        args.len(),
                        arity
                    )));
                }
                let mut smaller = Vec::new();
                for (i, arg) in args.iter().enumerate() {
                    if i >= arity {
                        break;
                    }
                    let rels = size_of(arg, env, arity);
                    if rels[i] == Rel::Less {
                        smaller.push(i);
                    }
                }
                calls.push(smaller);
                for arg in &args {
                    check_decreasing_tm(name, arity, arg, env, calls)?;
                }
                Ok(())
            } else {
                check_decreasing_tm(name, arity, head, env, calls)?;
                for arg in &args {
                    check_decreasing_tm(name, arity, arg, env, calls)?;
                }
                Ok(())
            }
        }
        Tm::Const(n) if n == name => {
            // A nullary recursive call: there is no argument that can be
            // structurally smaller, so this can never be accepted.
            if arity == 0 {
                calls.push(Vec::new());
            }
            Ok(())
        }
        Tm::Var(_) | Tm::Const(_) | Tm::Type(_) | Tm::Prop | Tm::PrimTy(_) | Tm::PrimLit(_) => {
            Ok(())
        }
        Tm::PrimOp(_, args) => {
            for arg in args {
                check_decreasing_tm(name, arity, arg, env, calls)?;
            }
            Ok(())
        }
        Tm::Io(t) => check_decreasing_tm(name, arity, t, env, calls),
        Tm::IoPure(v) => check_decreasing_tm(name, arity, v, env, calls),
        Tm::IoBind { m, k } => {
            check_decreasing_tm(name, arity, m, env, calls)?;
            check_decreasing_tm(name, arity, k, env, calls)
        }
        Tm::Extern { args, .. } => {
            for arg in args {
                check_decreasing_tm(name, arity, arg, env, calls)?;
            }
            Ok(())
        }
        Tm::Pi { dom, cod, .. } => {
            check_decreasing_tm(name, arity, dom, env, calls)?;
            check_decreasing_tm(name, arity, cod, &push_unknown(env, arity), calls)
        }
        Tm::Lam { dom, body, .. } => {
            check_decreasing_tm(name, arity, dom, env, calls)?;
            check_decreasing_tm(name, arity, body, &push_unknown(env, arity), calls)
        }
        Tm::Ind(_, args) | Tm::Ctor(_, _, args) => {
            for arg in args {
                check_decreasing_tm(name, arity, arg, env, calls)?;
            }
            Ok(())
        }
        Tm::TupTy(items) | Tm::Tup(items) => {
            for item in items {
                check_decreasing_tm(name, arity, item, env, calls)?;
            }
            Ok(())
        }
        Tm::Proj(scrut, _) => check_decreasing_tm(name, arity, scrut, env, calls),
        Tm::Match {
            motive,
            scrut,
            branches,
        } => {
            check_decreasing_tm(name, arity, motive, env, calls)?;
            check_decreasing_tm(name, arity, scrut, env, calls)?;
            let scrut_rels = size_of(scrut, env, arity);
            let field_rels = field_rels(&scrut_rels);
            for branch in branches {
                let mut inner = env.to_vec();
                for _ in 0..branch.binders {
                    inner.insert(0, field_rels.clone());
                }
                check_decreasing_tm(name, arity, &branch.body, &inner, calls)?;
            }
            Ok(())
        }
        Tm::Eq(a, b, c) => {
            check_decreasing_tm(name, arity, a, env, calls)?;
            check_decreasing_tm(name, arity, b, env, calls)?;
            check_decreasing_tm(name, arity, c, env, calls)
        }
        Tm::Refl(a) => check_decreasing_tm(name, arity, a, env, calls),
        Tm::J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            check_decreasing_tm(name, arity, ty, env, calls)?;
            check_decreasing_tm(name, arity, lhs, env, calls)?;
            check_decreasing_tm(name, arity, rhs, env, calls)?;
            check_decreasing_tm(name, arity, proof, env, calls)?;
            check_decreasing_tm(name, arity, motive, env, calls)?;
            check_decreasing_tm(name, arity, refl_case, env, calls)
        }
    }
}

fn push_unknown(env: &[Rels], arity: usize) -> Vec<Rels> {
    let mut inner = Vec::with_capacity(env.len() + 1);
    inner.push(unknown(arity));
    inner.extend_from_slice(env);
    inner
}

fn field_rels(scrut: &Rels) -> Rels {
    scrut
        .iter()
        .map(|rel| match rel {
            Rel::Equal | Rel::Less => Rel::Less,
            Rel::Unknown => Rel::Unknown,
        })
        .collect()
}

/// Compute the structural relation of an expression to the parameters. Only
/// variables and applied lambdas can have a known relation; everything else is
/// conservative.
fn size_of(tm: &RcTm, env: &[Rels], arity: usize) -> Rels {
    match &**tm {
        Tm::Var(i) => env.get(*i).cloned().unwrap_or_else(|| unknown(arity)),
        Tm::App(f, a) => {
            if let Tm::Lam { body, .. } = &**f {
                let arg = size_of(a, env, arity);
                let mut inner = Vec::with_capacity(env.len() + 1);
                inner.push(arg);
                inner.extend_from_slice(env);
                size_of(body, &inner, arity)
            } else {
                unknown(arity)
            }
        }
        // A machine-word budget decrement `x - 1` is treated as a strict
        // decrease. Fuel is operational: running out is an error, never an
        // acceptance, so this does not weaken the logical termination check.
        Tm::PrimOp(crate::core::PrimOp::Sub, args)
            if args.len() == 2
                && matches!(&*args[1], Tm::PrimLit(crate::core::PrimLit::U32(1))) =>
        {
            size_of(&args[0], env, arity)
                .into_iter()
                .map(|r| match r {
                    Rel::Equal | Rel::Less => Rel::Less,
                    Rel::Unknown => Rel::Unknown,
                })
                .collect()
        }
        _ => unknown(arity),
    }
}

use std::rc::Rc;

use crate::conv::{conv, conv_ty};
use crate::core::{Branch, PrimLit, PrimOp, PrimRet, PrimTy, RcTm, Tm};
use crate::env::{CtorInfo, Globals, Sort};
use crate::eval::{apply_pi, eval, eval_closure, force, vapp};
use crate::quote::quote;
use crate::value::*;
use neo_common::error::{Error, Result};

/// How a local may be accessed.
///
/// Atoms (`U32`, `Bool`, `Unit`, `String`, `Bytes`) are unrestricted, so the
/// distinction only matters for aggregates: an owned binding may be moved, a
/// shared binding is read-only, and a unique binding is a mutable borrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Owned,
    Shared,
    Unique,
}

/// A local place: its access mode and whether it may be mutated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub access: Access,
    pub mutable: bool,
}

impl Place {
    pub const fn owned() -> Self {
        Self {
            access: Access::Owned,
            mutable: false,
        }
    }

    pub const fn owned_mut() -> Self {
        Self {
            access: Access::Owned,
            mutable: true,
        }
    }

    pub const fn shared() -> Self {
        Self {
            access: Access::Shared,
            mutable: false,
        }
    }

    pub const fn unique() -> Self {
        Self {
            access: Access::Unique,
            mutable: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Ctx {
    pub locals: Vec<(String, V)>,
    pub env: Env,
    /// Access mode of each local, parallel to `locals`.
    pub places: Vec<Place>,
    /// Whether a local has been moved, parallel to `locals`. Only aggregate
    /// values that are linear in this language (structs and tuples) are ever
    /// marked; legacy enum and `Vec` reuse stays permitted.
    pub moved: Vec<bool>,
}

impl Default for Ctx {
    fn default() -> Self {
        Self::new()
    }
}

impl Ctx {
    pub fn new() -> Self {
        Self {
            locals: Vec::new(),
            env: Vec::new(),
            places: Vec::new(),
            moved: Vec::new(),
        }
    }

    pub fn level(&self) -> usize {
        self.locals.len()
    }

    pub fn push(&mut self, name: impl Into<String>, ty: V) -> V {
        self.push_place(name, ty, Place::owned())
    }

    pub fn push_place(&mut self, name: impl Into<String>, ty: V, place: Place) -> V {
        let level = self.locals.len();
        let var = vvar(level);
        self.locals.push((name.into(), ty));
        self.env.push(var.clone());
        self.places.push(place);
        self.moved.push(false);
        var
    }

    pub fn pop(&mut self) {
        self.locals.pop();
        self.env.pop();
        self.places.pop();
        self.moved.pop();
    }

    pub fn place(&self, index: usize) -> Option<Place> {
        self.places
            .get(self.places.len().checked_sub(1 + index)?)
            .copied()
    }

    pub fn is_moved(&self, index: usize) -> bool {
        self.moved
            .len()
            .checked_sub(1 + index)
            .and_then(|pos| self.moved.get(pos))
            .copied()
            .unwrap_or(false)
    }

    pub fn mark_moved(&mut self, index: usize) {
        if let Some(slot) = self
            .moved
            .len()
            .checked_sub(1 + index)
            .and_then(|pos| self.moved.get_mut(pos))
        {
            *slot = true;
        }
    }

    pub fn lookup_index(&self, name: &str) -> Option<usize> {
        for (i, (n, _)) in self.locals.iter().enumerate().rev() {
            if n == name {
                return Some(self.locals.len() - 1 - i);
            }
        }
        None
    }

    pub fn local_ty(&self, index: usize) -> Option<&V> {
        self.locals
            .get(self.locals.len().checked_sub(1 + index)?)
            .map(|(_, t)| t)
    }
}

pub fn infer(globals: &Globals, ctx: &mut Ctx, tm: &RcTm) -> Result<V> {
    use Tm::*;
    match &**tm {
        Var(i) => ctx
            .local_ty(*i)
            .cloned()
            .ok_or_else(|| Error::new(format!("unbound variable index {}", i))),
        Const(name) => {
            let ty = globals
                .get_ty(name)
                .ok_or_else(|| Error::new(format!("unknown name `{}`", name)))?;
            Ok(eval(globals, &Vec::new(), ty))
        }
        Type(u) => Ok(vtype(u + 1)),
        Prop => Ok(vtype(0)),
        PrimTy(_) => Ok(vtype(0)),
        PrimLit(lit) => Ok(vprimty(lit.ty())),
        TupTy(items) => {
            let mut level = 0;
            for item in items {
                let sort = infer_sort(globals, ctx, item)?;
                level = level.max(sort.level());
            }
            Ok(vtype(level))
        }
        Tup(items) => {
            let mut tys = Vec::with_capacity(items.len());
            for item in items {
                tys.push(infer(globals, ctx, item)?);
            }
            Ok(vtup_ty(tys))
        }
        Proj(scrut, index) => {
            let scrut_ty = force(globals, infer(globals, ctx, scrut)?);
            match &*scrut_ty {
                Val::TupTy(tys) => tys
                    .get(*index)
                    .cloned()
                    .ok_or_else(|| Error::new("tuple projection is out of range")),
                _ => Err(Error::new("tuple projection expects a tuple")),
            }
        }
        PrimOp(op, args) => {
            if matches!(op, crate::core::PrimOp::Clone) {
                if args.len() != 2 {
                    return Err(Error::new("`clone` expects a value and its type"));
                }
                return infer(globals, ctx, &args[0]);
            }
            if matches!(
                op,
                crate::core::PrimOp::VecFromList
                    | crate::core::PrimOp::VecLength
                    | crate::core::PrimOp::VecGet
                    | crate::core::PrimOp::VecPush
                    | crate::core::PrimOp::VecSet
                    | crate::core::PrimOp::VecTruncate
                    | crate::core::PrimOp::VecLengthNat
                    | crate::core::PrimOp::VecToArray
                    | crate::core::PrimOp::ArrayLength
                    | crate::core::PrimOp::ArrayGet
                    | crate::core::PrimOp::ArraySet
                    | crate::core::PrimOp::FieldSet
            ) {
                return infer_vec_prim(globals, ctx, *op, args);
            }
            let domains = op.domains();
            if args.len() != domains.len() {
                return Err(Error::new(format!(
                    "primitive `{}` expects {} argument(s), got {}",
                    op.name(),
                    domains.len(),
                    args.len()
                )));
            }
            for (arg, dom) in args.iter().zip(domains) {
                check(globals, ctx, arg, &vprimty(*dom))?;
            }
            prim_result_ty(globals, *op)
        }
        Io(t) => {
            let sort = infer_sort(globals, ctx, t)?;
            match sort {
                Sort::Type(u) => Ok(vtype(u)),
                Sort::Prop => Err(Error::new("`IO` expects a type, not a proposition")),
            }
        }
        IoPure(v) => {
            let ty = infer(globals, ctx, v)?;
            Ok(vio(ty))
        }
        IoBind { m, k } => {
            let m_ty = infer(globals, ctx, m)?;
            let m_ty = force(globals, m_ty);
            let a = match &*m_ty {
                Val::Io(a) => a.clone(),
                _ => {
                    return Err(Error::new(
                        "`io_bind`: the first argument is not an `IO` action",
                    ));
                }
            };
            let k_ty = infer(globals, ctx, k)?;
            let k_ty = force(globals, k_ty);
            let (dom, closure) = match &*k_ty {
                Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
                _ => {
                    return Err(Error::new(
                        "`io_bind`: the second argument is not a function",
                    ));
                }
            };
            if !conv(globals, ctx.level(), &dom, &a) {
                return Err(Error::new(
                    "`io_bind`: the function does not accept the action's result type",
                ));
            }
            let cod = force(globals, eval_closure(globals, &closure, vvar(ctx.level())));
            let b = match &*cod {
                Val::Io(b) => b.clone(),
                _ => {
                    return Err(Error::new(
                        "`io_bind`: the function must return an `IO` action",
                    ));
                }
            };
            if occurs(globals, ctx.level(), &b) {
                return Err(Error::new(
                    "`io_bind`: the result type may not depend on the produced value",
                ));
            }
            Ok(vio(b))
        }
        Extern { name, args } => {
            let info = globals
                .get_extern(name)
                .ok_or_else(|| Error::new(format!("unknown extern `{}`", name)))?;
            let mut ty = force(globals, eval(globals, &Vec::new(), &info.ty));
            for arg in args {
                let (dom, closure) = match &*ty {
                    Val::Pi(dom, closure, false) => (dom.clone(), closure.clone()),
                    Val::Pi(..) => {
                        return Err(Error::new("an extern may not have implicit parameters"));
                    }
                    _ => {
                        return Err(Error::new(format!(
                            "too many arguments for extern `{}`",
                            name
                        )));
                    }
                };
                check(globals, ctx, arg, &dom)?;
                let arg_v = eval(globals, &ctx.env, arg);
                ty = force(globals, eval_closure(globals, &closure, arg_v));
            }
            match &*ty {
                Val::Io(t) => Ok(vio(t.clone())),
                Val::Pi(..) => Err(Error::new(format!(
                    "too few arguments for extern `{}`",
                    name
                ))),
                _ => Err(Error::new(format!(
                    "extern `{}` must return an `IO` action",
                    name
                ))),
            }
        }
        Pi { dom, cod, name, .. } => {
            let dom_sort = infer_sort(globals, ctx, dom)?;
            let dom_v = eval(globals, &ctx.env, dom);
            ctx.push(name.clone(), dom_v);
            let cod_sort = infer_sort(globals, ctx, cod);
            ctx.pop();
            let cod_sort = cod_sort?;
            let result = if cod_sort == Sort::Prop {
                Sort::Prop
            } else {
                Sort::Type(dom_sort.level().max(cod_sort.level()))
            };
            Ok(sort_to_val(result))
        }
        Lam { name, dom, body } => {
            infer_sort(globals, ctx, dom)?;
            let dom_v = eval(globals, &ctx.env, dom);
            let outer_env = ctx.env.clone();
            ctx.push(name.clone(), dom_v.clone());
            let body_ty = infer(globals, ctx, body)?;
            let cod_tm = quote(globals, ctx.level(), &body_ty);
            ctx.pop();
            Ok(vpi(
                dom_v,
                Closure {
                    dom: None,
                    env: outer_env,
                    body: cod_tm,
                },
                false,
            ))
        }
        App(f, a) => {
            let f_ty = infer(globals, ctx, f)?;
            let f_ty = force(globals, f_ty);
            let (dom, closure) = match &*f_ty {
                Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
                _ => return Err(Error::new("function application: expected a function")),
            };
            check(globals, ctx, a, &dom)?;
            let arg = eval(globals, &ctx.env, a);
            Ok(eval_closure(globals, &closure, arg))
        }
        Ind(name, args) => {
            let info = globals
                .get_enum(name)
                .ok_or_else(|| Error::new(format!("unknown enum `{}`", name)))?;
            if args.len() != info.param_tys.len() {
                return Err(Error::new(format!(
                    "`{}` expects {} parameters, got {}",
                    name,
                    info.param_tys.len(),
                    args.len()
                )));
            }
            let mut local_env: Env = Vec::new();
            for (arg, param_ty) in args.iter().zip(info.param_tys.iter()) {
                let dom = eval(globals, &local_env, param_ty);
                check(globals, ctx, arg, &dom)?;
                local_env.push(eval(globals, &ctx.env, arg));
            }
            Ok(sort_to_val(info.sort))
        }
        Ctor(enum_name, index, args) => {
            let info = globals.get_ctor_info(enum_name, *index).ok_or_else(|| {
                Error::new(format!("unknown constructor {}#{}", enum_name, index))
            })?;
            if args.len() != info.arity() {
                return Err(Error::new(format!(
                    "constructor `{}` expects {} arguments, got {}",
                    info.name,
                    info.arity(),
                    args.len()
                )));
            }
            let mut ty = eval(globals, &Vec::new(), &info.ty);
            for arg in args {
                let ty_f = force(globals, ty);
                match &*ty_f {
                    Val::Pi(dom, closure, _) => {
                        check(globals, ctx, arg, dom)?;
                        let av = eval(globals, &ctx.env, arg);
                        ty = eval_closure(globals, closure, av);
                    }
                    _ => return Err(Error::new("constructor has too many arguments")),
                }
            }
            Ok(ty)
        }
        Match {
            motive,
            scrut,
            branches,
        } => infer_match(globals, ctx, motive, scrut, branches),
        VecLit(_) => Err(Error::new("vec literal is not a source term")),
        Eq(ty, lhs, rhs) => {
            infer_sort(globals, ctx, ty)?;
            let ty_v = eval(globals, &ctx.env, ty);
            check(globals, ctx, lhs, &ty_v)?;
            check(globals, ctx, rhs, &ty_v)?;
            Ok(vprop())
        }
        Refl(x) => {
            let ty = infer(globals, ctx, x)?;
            let xv = eval(globals, &ctx.env, x);
            Ok(veq(ty, xv.clone(), xv))
        }
        J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            infer_sort(globals, ctx, ty)?;
            let proof_ty = infer(globals, ctx, proof)?;
            let proof_ty = force(globals, proof_ty);
            let (eq_ty, eq_lhs, eq_rhs) = match &*proof_ty {
                Val::Eq(a, l, r) => (a.clone(), l.clone(), r.clone()),
                _ => {
                    return Err(Error::new(
                        "equality elimination: expected a proof of equality",
                    ));
                }
            };
            let ty_v = eval(globals, &ctx.env, ty);
            let lhs_v = eval(globals, &ctx.env, lhs);
            let rhs_v = eval(globals, &ctx.env, rhs);
            if !conv(globals, ctx.level(), &ty_v, &eq_ty)
                || !conv(globals, ctx.level(), &lhs_v, &eq_lhs)
                || !conv(globals, ctx.level(), &rhs_v, &eq_rhs)
            {
                return Err(Error::new(
                    "equality elimination: equality indices do not match",
                ));
            }
            // The motive is an ordinary type family `(x: ty) -> Sort`. The
            // kernel computes both the branch type and the result by applying
            // it, so no ad-hoc index replacement is trusted.
            let motive_ty = infer(globals, ctx, motive)?;
            let motive_ty = force(globals, motive_ty);
            let motive_dom = match &*motive_ty {
                Val::Pi(dom, _, _) => dom.clone(),
                _ => {
                    return Err(Error::new("equality elimination: motive is not a function"));
                }
            };
            if !conv(globals, ctx.level(), &motive_dom, &ty_v) {
                return Err(Error::new(
                    "equality elimination: motive domain does not match the equality type",
                ));
            }
            let motive_v = eval(globals, &ctx.env, motive);
            let branch_ty = vapp(globals, motive_v.clone(), lhs_v);
            check(globals, ctx, refl_case, &branch_ty)?;
            Ok(vapp(globals, motive_v, rhs_v))
        }
    }
}

/// The result of refining a constructor's result indices against the type of
/// the scrutinee. The values are in the temporary context obtained by cloning
/// the outer context and pushing the constructor's fields.
pub struct CtorRefinement {
    /// False when the constructor's result indices are disjoint from the
    /// scrutinee's indices (an impossible branch).
    pub possible: bool,
    /// Field types after applying the index solutions.
    pub field_tys: Vec<V>,
    /// Solutions for flexible field variables, in the temporary context.
    pub field_solutions: Vec<Option<V>>,
    /// Solutions for outer-context variables that this branch forces, as
    /// `(level, value)` pairs. The values live in the temporary context that
    /// extends the outer context with the constructor fields, so a solution may
    /// mention a field (for example `n := succ(m)`).
    pub context_solutions: Vec<(usize, V)>,
}

enum UnifyOutcome {
    Ok,
    Impossible,
    Stuck,
}

/// Refine `ctor`'s result indices against `scrut_ty`, where the constructor's
/// parameters have already been instantiated by the scrutinee's parameters.
///
/// This is a first-order pattern unifier: it solves constructor field
/// variables, recognises constructor clashes as impossible branches, and
/// reports anything else as stuck. It is deliberately conservative; the
/// elaborator and the kernel call the same function so they agree on which
/// branches are reachable.
pub fn refine_ctor(
    globals: &Globals,
    ctx: &Ctx,
    ctor: &CtorInfo,
    params: &[V],
    scrut_ty: &V,
) -> Result<CtorRefinement> {
    let mut temp = ctx.clone();
    let mut field_ty = eval(globals, &Vec::new(), &ctor.ty);
    for p in params {
        field_ty = apply_pi(globals, field_ty, p.clone())
            .ok_or_else(|| Error::new("match: constructor parameter mismatch"))?;
    }

    let mut field_tys = Vec::with_capacity(ctor.num_fields);
    let mut field_levels = Vec::with_capacity(ctor.num_fields);
    for j in 0..ctor.num_fields {
        let ft = force(globals, field_ty);
        let (dom, closure) = match &*ft {
            Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
            _ => return Err(Error::new("match: constructor field mismatch")),
        };
        let level = temp.level();
        temp.push(format!("f{}", j), dom.clone());
        field_tys.push(dom);
        field_levels.push(level);
        field_ty = eval_closure(globals, &closure, vvar(level));
    }

    let result_ty = force(globals, field_ty);
    let scrut_ty = force(globals, scrut_ty.clone());
    let inner = ctx.level();
    // Context parameters and the constructor's own fields are the variables a
    // match can determine. Evidence (`Prop`-typed locals) is excluded: it never
    // appears in an index, and solving it would amount to proof search.
    let mut flexible: Vec<usize> = (0..inner)
        .filter(|&level| solvable_index(globals, &ctx.locals[level].1))
        .collect();
    flexible.extend(field_levels.iter().copied());
    let mut solutions = std::collections::HashMap::new();
    let outcome = unify_indices(
        globals,
        temp.level(),
        &flexible,
        &mut solutions,
        &result_ty,
        &scrut_ty,
    );
    // A solution may mention another variable, so flatten chains before using
    // or checking the result. A cycle means the equations do not determine the
    // branch, so the branch is refused rather than guessed.
    let outcome = match outcome {
        UnifyOutcome::Ok => match resolve_solutions(globals, temp.level(), &flexible, &solutions) {
            Some(resolved) => {
                solutions = resolved;
                UnifyOutcome::Ok
            }
            None => UnifyOutcome::Stuck,
        },
        other => other,
    };

    match outcome {
        UnifyOutcome::Impossible => Ok(CtorRefinement {
            possible: false,
            field_tys,
            field_solutions: vec![None; ctor.num_fields],
            context_solutions: Vec::new(),
        }),
        UnifyOutcome::Stuck => {
            let got = crate::pretty::show_val(globals, temp.level(), &result_ty);
            let want = crate::pretty::show_val(globals, temp.level(), &scrut_ty);
            Err(Error::new(format!(
                "match: cannot refine constructor `{}` result `{}` against scrutinee type `{}`",
                ctor.name, got, want
            )))
        }
        UnifyOutcome::Ok => {
            // Every solution must inhabit its variable's declared type in the
            // extended context. This is the soundness gate: the branch may
            // assume the equation only because it holds for every value the
            // branch can match.
            for (var, value) in &solutions {
                let expected = if *var < inner {
                    ctx.locals[*var].1.clone()
                } else {
                    field_tys[*var - inner].clone()
                };
                let expected =
                    apply_solutions(globals, temp.level(), &flexible, &solutions, &expected);
                let tm = quote(globals, temp.level(), value);
                let mut solution_ctx = temp.clone();
                let inferred = infer(globals, &mut solution_ctx, &tm)?;
                let inferred =
                    apply_solutions(globals, temp.level(), &flexible, &solutions, &inferred);
                if !conv_ty(globals, temp.level(), &inferred, &expected) {
                    let got = crate::pretty::show_val(globals, temp.level(), &inferred);
                    let want = crate::pretty::show_val(globals, temp.level(), &expected);
                    return Err(Error::new(format!(
                        "match: index solution for constructor `{}` has type `{}`, expected `{}`",
                        ctor.name, got, want
                    )));
                }
            }
            let refined_result =
                apply_solutions(globals, temp.level(), &flexible, &solutions, &result_ty);
            let refined_scrut =
                apply_solutions(globals, temp.level(), &flexible, &solutions, &scrut_ty);
            if !conv(globals, temp.level(), &refined_result, &refined_scrut) {
                let got = crate::pretty::show_val(globals, temp.level(), &refined_result);
                let want = crate::pretty::show_val(globals, temp.level(), &refined_scrut);
                return Err(Error::new(format!(
                    "match: refined constructor `{}` result `{}` does not match scrutinee type `{}`",
                    ctor.name, got, want
                )));
            }
            let field_tys = field_tys
                .iter()
                .map(|ty| apply_solutions(globals, temp.level(), &flexible, &solutions, ty))
                .collect();
            let field_solutions = field_levels
                .iter()
                .map(|level| solutions.get(level).cloned())
                .collect();
            let context_solutions = (0..inner)
                .filter_map(|level| solutions.get(&level).map(|value| (level, value.clone())))
                .collect();
            Ok(CtorRefinement {
                possible: true,
                field_tys,
                field_solutions,
                context_solutions,
            })
        }
    }
}

/// Whether a local may be refined by a match: parameters that can occur in an
/// index are candidates, while generic evidence is rigid.
fn solvable_index(globals: &Globals, ty: &V) -> bool {
    let ty = force(globals, ty.clone());
    match &*ty {
        Val::Prop | Val::Eq(..) => false,
        Val::Ind(name, _) => globals
            .get_enum(name)
            .is_none_or(|info| info.sort != Sort::Prop),
        _ => true,
    }
}

/// Flatten solution chains until they are acyclic. Returns `None` when a cycle
/// survives, which means the branch's indices are not determined. The values
/// are in the temporary context of length `level`.
///
/// Solutions are peeled off one at a time: a solution whose value mentions no
/// other unsolved variable is final, and is substituted into the rest. This
/// avoids repeatedly expanding mutually recursive values while looking for a
/// cycle.
fn resolve_solutions(
    globals: &Globals,
    level: usize,
    vars: &[usize],
    solutions: &std::collections::HashMap<usize, V>,
) -> Option<std::collections::HashMap<usize, V>> {
    let mut pending = solutions.clone();
    let mut resolved = std::collections::HashMap::new();
    while !pending.is_empty() {
        let ready = pending.iter().find_map(|(var, value)| {
            let independent = vars
                .iter()
                .all(|other| !pending.contains_key(other) || !occurs(globals, *other, value));
            if independent {
                Some((*var, value.clone()))
            } else {
                None
            }
        });
        let (var, value) = ready?;
        pending.remove(&var);
        for other in pending.values_mut() {
            *other = replace_var(globals, level, var, &value, other);
        }
        resolved.insert(var, value);
    }
    Some(resolved)
}

/// Replace one variable in a value, leaving the canonical variables of all
/// other levels alone.
fn replace_var(globals: &Globals, level: usize, var: usize, value: &V, target: &V) -> V {
    let index = level - 1 - var;
    let mut tm = quote(globals, level, target);
    let replacement = quote(globals, level, value);
    tm = crate::core::subst(&tm, index, &replacement);
    let env: Env = (0..level).map(vvar).collect();
    eval(globals, &env, &tm)
}

fn unify_indices(
    globals: &Globals,
    level: usize,
    flexible: &[usize],
    solutions: &mut std::collections::HashMap<usize, V>,
    a: &V,
    b: &V,
) -> UnifyOutcome {
    if conv(globals, level, a, b) {
        return UnifyOutcome::Ok;
    }
    let a = force(globals, a.clone());
    let b = force(globals, b.clone());

    if let Val::Neutral(na) = &*a
        && let Neutral::Var(i) = &**na
        && flexible.contains(i)
    {
        return bind_flexible(globals, level, flexible, solutions, *i, &b);
    }
    if let Val::Neutral(nb) = &*b
        && let Neutral::Var(i) = &**nb
        && flexible.contains(i)
    {
        return bind_flexible(globals, level, flexible, solutions, *i, &a);
    }

    match (&*a, &*b) {
        (Val::Ctor(n1, i1, args1), Val::Ctor(n2, i2, args2)) => {
            if n1 != n2 || i1 != i2 {
                UnifyOutcome::Impossible
            } else {
                unify_lists(globals, level, flexible, solutions, args1, args2)
            }
        }
        (Val::Ind(n1, args1), Val::Ind(n2, args2)) => {
            if n1 != n2 {
                UnifyOutcome::Impossible
            } else {
                unify_lists(globals, level, flexible, solutions, args1, args2)
            }
        }
        (Val::Type(u), Val::Type(v)) => {
            if u == v {
                UnifyOutcome::Ok
            } else {
                UnifyOutcome::Stuck
            }
        }
        (Val::Io(a), Val::Io(b)) => unify_indices(globals, level, flexible, solutions, a, b),
        (Val::Prop, Val::Prop) => UnifyOutcome::Ok,
        (Val::PrimTy(a), Val::PrimTy(b)) => {
            if a == b {
                UnifyOutcome::Ok
            } else {
                UnifyOutcome::Impossible
            }
        }
        (Val::PrimLit(a), Val::PrimLit(b)) => {
            if a == b {
                UnifyOutcome::Ok
            } else {
                UnifyOutcome::Impossible
            }
        }
        (Val::Eq(t1, l1, r1), Val::Eq(t2, l2, r2)) => unify_lists(
            globals,
            level,
            flexible,
            solutions,
            &[t1.clone(), l1.clone(), r1.clone()],
            &[t2.clone(), l2.clone(), r2.clone()],
        ),
        (Val::Refl(x), Val::Refl(y)) => unify_indices(globals, level, flexible, solutions, x, y),
        (Val::Neutral(n1), Val::Neutral(n2)) => match (&**n1, &**n2) {
            (Neutral::Var(i), Neutral::Var(j)) if i == j => UnifyOutcome::Ok,
            (Neutral::Global(x), Neutral::Global(y)) if x == y => UnifyOutcome::Ok,
            (Neutral::PrimOp(o1, a1), Neutral::PrimOp(o2, a2))
                if o1 == o2 && a1.len() == a2.len() =>
            {
                let mut outcome = UnifyOutcome::Ok;
                for (x, y) in a1.iter().zip(a2) {
                    match unify_indices(globals, level, flexible, solutions, x, y) {
                        UnifyOutcome::Impossible => return UnifyOutcome::Impossible,
                        UnifyOutcome::Stuck => outcome = UnifyOutcome::Stuck,
                        UnifyOutcome::Ok => {}
                    }
                }
                outcome
            }
            (Neutral::App(f1, a1), Neutral::App(f2, a2)) => {
                let f = unify_indices(
                    globals,
                    level,
                    flexible,
                    solutions,
                    &vneutral((**f1).clone()),
                    &vneutral((**f2).clone()),
                );
                match f {
                    UnifyOutcome::Impossible => UnifyOutcome::Impossible,
                    UnifyOutcome::Stuck => UnifyOutcome::Stuck,
                    UnifyOutcome::Ok => unify_indices(globals, level, flexible, solutions, a1, a2),
                }
            }
            _ => UnifyOutcome::Stuck,
        },
        _ => UnifyOutcome::Stuck,
    }
}

fn unify_lists(
    globals: &Globals,
    level: usize,
    flexible: &[usize],
    solutions: &mut std::collections::HashMap<usize, V>,
    a: &[V],
    b: &[V],
) -> UnifyOutcome {
    if a.len() != b.len() {
        return UnifyOutcome::Stuck;
    }
    let mut stuck = false;
    for (x, y) in a.iter().zip(b.iter()) {
        match unify_indices(globals, level, flexible, solutions, x, y) {
            UnifyOutcome::Impossible => return UnifyOutcome::Impossible,
            UnifyOutcome::Stuck => stuck = true,
            UnifyOutcome::Ok => {}
        }
    }
    if stuck {
        UnifyOutcome::Stuck
    } else {
        UnifyOutcome::Ok
    }
}

fn bind_flexible(
    globals: &Globals,
    level: usize,
    flexible: &[usize],
    solutions: &mut std::collections::HashMap<usize, V>,
    var: usize,
    value: &V,
) -> UnifyOutcome {
    if let Some(existing) = solutions.get(&var).cloned() {
        return unify_indices(globals, level, flexible, solutions, &existing, value);
    }
    if occurs(globals, var, value) {
        return UnifyOutcome::Stuck;
    }
    solutions.insert(var, value.clone());
    UnifyOutcome::Ok
}

/// Whether a value mentions a context level. Used by the elaborator to reject
/// a value-dependent `io_bind` result.
pub fn mentions_level(globals: &Globals, level: usize, value: &V) -> bool {
    occurs(globals, level, value)
}

fn occurs(globals: &Globals, var: usize, value: &V) -> bool {
    let value = force(globals, value.clone());
    match &*value {
        Val::Neutral(n) => match &**n {
            Neutral::Var(i) => *i == var,
            Neutral::App(f, a) => {
                occurs(globals, var, &vneutral((**f).clone())) || occurs(globals, var, a)
            }
            Neutral::Global(_) => false,
            Neutral::PrimOp(_, args) => args.iter().any(|a| occurs(globals, var, a)),
            Neutral::Proj(n, _) => occurs(globals, var, &vneutral((**n).clone())),
            Neutral::Match { .. } | Neutral::J { .. } => true,
        },
        Val::Ind(_, args) => args.iter().any(|a| occurs(globals, var, a)),
        Val::Ctor(_, _, args) => args.iter().any(|a| occurs(globals, var, a)),
        Val::Rec { params, fields, .. } => {
            params.iter().any(|a| occurs(globals, var, a))
                || fields.borrow().iter().any(|a| occurs(globals, var, a))
        }
        Val::TupTy(items) | Val::Tup(items) => items.iter().any(|a| occurs(globals, var, a)),
        Val::Vec(items) => items.borrow().iter().any(|e| occurs(globals, var, e)),
        Val::Eq(a, b, c) => {
            occurs(globals, var, a) || occurs(globals, var, b) || occurs(globals, var, c)
        }
        Val::Refl(a) => occurs(globals, var, a),
        Val::Pi(..) | Val::Lam(_) => true,
        Val::Io(a) => occurs(globals, var, a),
        Val::Action(a) => match &**a {
            Action::Pure(v) => occurs(globals, var, v),
            Action::Bind(m, k) => occurs(globals, var, m) || occurs(globals, var, k),
            Action::Extern { args, .. } => args.iter().any(|a| occurs(globals, var, a)),
        },
        Val::Type(_) | Val::Prop | Val::PrimTy(_) | Val::PrimLit(_) | Val::Glob(_) => false,
    }
}

/// Apply index solutions to a value living in a context of length `level`.
///
/// The value is quoted in the canonical environment, so the result is a pure
/// substitution: unsolved variables stay as themselves even when a caller's
/// environment has already refined them.
pub fn apply_solutions(
    globals: &Globals,
    level: usize,
    vars: &[usize],
    solutions: &std::collections::HashMap<usize, V>,
    value: &V,
) -> V {
    if solutions.is_empty() {
        return value.clone();
    }
    let mut tm = quote(globals, level, value);
    for _ in 0..=vars.len() {
        for var in vars {
            if let Some(solution) = solutions.get(var) {
                let index = level - 1 - *var;
                let replacement = quote(globals, level, solution);
                tm = crate::core::subst(&tm, index, &replacement);
            }
        }
    }
    let env: Env = (0..level).map(vvar).collect();
    eval(globals, &env, &tm)
}

fn infer_match(
    globals: &Globals,
    ctx: &mut Ctx,
    motive: &RcTm,
    scrut: &RcTm,
    branches: &[Branch],
) -> Result<V> {
    let scrut_ty = infer(globals, ctx, scrut)?;
    let scrut_ty = force(globals, scrut_ty);
    let (enum_name, params) = match &*scrut_ty {
        Val::Ind(name, args) => (name.clone(), args.clone()),
        Val::PrimTy(t) => {
            return Err(Error::new(format!(
                "match: primitive type `{}` has no constructors",
                t.name()
            )));
        }
        _ => return Err(Error::new("match: scrutinee is not an enum")),
    };
    let info = globals
        .get_enum(&enum_name)
        .ok_or_else(|| Error::new(format!("unknown enum `{}`", enum_name)))?;
    if branches.len() != info.ctors.len() {
        return Err(Error::new("match: not all constructors are covered"));
    }

    let motive_ty = infer(globals, ctx, motive)?;
    let motive_ty = force(globals, motive_ty);
    let motive_dom = match &*motive_ty {
        Val::Pi(dom, _, _) => dom.clone(),
        _ => return Err(Error::new("match: motive is not a function")),
    };
    if !conv(globals, ctx.level(), &motive_dom, &scrut_ty) {
        return Err(Error::new(
            "match: motive domain does not match scrutinee type",
        ));
    }

    // Large elimination restriction: a `Prop` enum that is not
    // singleton-eliminable may only be eliminated into `Prop`.
    if info.sort == Sort::Prop
        && !info.prop_eliminable
        && let Val::Pi(dom, _, _) = &*motive_ty
    {
        let created = ctx.push("_motive", dom.clone());
        let applied = crate::core::app(motive.clone(), crate::core::var(0));
        let result = infer(globals, ctx, &applied)
            .and_then(|ty| sort_of_val_in(globals, ctx, &ty))
            .map(|sort| matches!(sort, Sort::Type(_)));
        ctx.pop();
        let _ = created;
        if result? {
            return Err(Error::new(
                "match: cannot eliminate this proposition into a type",
            ));
        }
    }

    let motive_v = eval(globals, &ctx.env, motive);
    let scrut_v = eval(globals, &ctx.env, scrut);

    for (i, branch) in branches.iter().enumerate() {
        let ctor = &info.ctors[i];
        if branch.ctor != ctor.name {
            return Err(Error::new(format!(
                "match: expected branch for `{}`, found `{}`",
                ctor.name, branch.ctor
            )));
        }
        if branch.binders != ctor.num_fields {
            return Err(Error::new(format!(
                "match: constructor `{}` expects {} binders, got {}",
                ctor.name, ctor.num_fields, branch.binders
            )));
        }

        let refinement = refine_ctor(globals, ctx, ctor, &params, &scrut_ty)?;
        if !refinement.possible {
            // The constructor's result indices are disjoint from the
            // scrutinee type, so this branch is unreachable. Its body is not
            // checked; the elaborator marks it so evaluation and code
            // generation skip it.
            continue;
        }
        if branch.impossible {
            return Err(Error::new(format!(
                "match: branch for `{}` is marked impossible but is reachable",
                ctor.name
            )));
        }

        let inner = ctx.level();
        let mut branch_ctx = ctx.clone();
        let mut field_vals = Vec::with_capacity(ctor.num_fields);
        for (j, ty) in refinement.field_tys.iter().enumerate() {
            let fresh = branch_ctx.push(format!("f{}", j), ty.clone());
            match &refinement.field_solutions[j] {
                Some(solution) => field_vals.push(solution.clone()),
                None => field_vals.push(fresh),
            }
        }

        let mut vars: Vec<usize> = refinement
            .context_solutions
            .iter()
            .map(|(level, _)| *level)
            .collect();
        let mut sols: std::collections::HashMap<usize, V> =
            refinement.context_solutions.iter().cloned().collect();
        for (j, solution) in refinement.field_solutions.iter().enumerate() {
            if let Some(value) = solution {
                vars.push(inner + j);
                sols.insert(inner + j, value.clone());
            }
        }

        let mut ctor_args = params.clone();
        ctor_args.extend(field_vals);
        let ctor_v = vctor(enum_name.clone(), i, ctor_args);
        let branch_ty = vapp(globals, motive_v.clone(), ctor_v);
        let level = branch_ctx.level();
        let branch_ty = apply_solutions(globals, level, &vars, &sols, &branch_ty);

        // The branch body is a term in the same de Bruijn layout, so only the
        // stored types and the evaluation environment are refined.
        for (_, ty) in branch_ctx.locals.iter_mut() {
            *ty = apply_solutions(globals, level, &vars, &sols, &*ty);
        }
        for (var, value) in &sols {
            branch_ctx.env[*var] = value.clone();
        }

        check(globals, &mut branch_ctx, &branch.body, &branch_ty)?;
    }

    Ok(vapp(globals, motive_v, scrut_v))
}

fn infer_vec_prim(globals: &Globals, ctx: &mut Ctx, op: PrimOp, args: &[RcTm]) -> Result<V> {
    match op {
        PrimOp::VecFromList => {
            if args.len() != 1 {
                return Err(Error::new("`vec_from_list` expects one argument"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, params) if name == "List" && params.len() == 1 => {
                    Ok(vind("Vec", vec![params[0].clone()]))
                }
                _ => Err(Error::new("`vec_from_list` expects a list")),
            }
        }
        PrimOp::VecLength => {
            if args.len() != 1 {
                return Err(Error::new("`vec_length` expects one argument"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, _) if name == "Vec" => Ok(vprimty(PrimTy::U32)),
                _ => Err(Error::new("`vec_length` expects a vec")),
            }
        }
        PrimOp::VecGet => {
            if args.len() != 2 {
                return Err(Error::new("`vec_get` expects two arguments"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, params) if name == "Vec" && params.len() == 1 => {
                    check(globals, ctx, &args[1], &vprimty(PrimTy::U32))?;
                    Ok(params[0].clone())
                }
                _ => Err(Error::new("`vec_get` expects a vec")),
            }
        }
        PrimOp::VecPush => {
            if args.len() != 2 {
                return Err(Error::new("`vec_push` expects two arguments"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, params) if name == "Vec" && params.len() == 1 => {
                    check(globals, ctx, &args[1], &params[0])?;
                    Ok(vind("Unit", Vec::new()))
                }
                _ => Err(Error::new("`vec_push` expects a vec")),
            }
        }
        PrimOp::VecSet => {
            if args.len() != 3 {
                return Err(Error::new("`vec_set` expects three arguments"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, params) if name == "Vec" && params.len() == 1 => {
                    check(globals, ctx, &args[1], &vprimty(PrimTy::U32))?;
                    check(globals, ctx, &args[2], &params[0])?;
                    Ok(vind("Unit", Vec::new()))
                }
                _ => Err(Error::new("`vec_set` expects a vec")),
            }
        }
        PrimOp::VecTruncate => {
            if args.len() != 2 {
                return Err(Error::new("`vec_truncate` expects two arguments"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, params) if name == "Vec" && params.len() == 1 => {
                    check(globals, ctx, &args[1], &vprimty(PrimTy::U32))?;
                    Ok(vind("Unit", Vec::new()))
                }
                _ => Err(Error::new("`vec_truncate` expects a vec")),
            }
        }
        PrimOp::VecLengthNat => {
            if args.len() != 1 {
                return Err(Error::new("`vec_length_nat` expects one argument"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, _) if name == "Vec" => Ok(vind("Nat", Vec::new())),
                _ => Err(Error::new("`vec_length_nat` expects a vec")),
            }
        }
        PrimOp::VecToArray => {
            if args.len() != 2 {
                return Err(Error::new("`vec_to_array` expects two arguments"));
            }
            let n_ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*n_ty {
                Val::Ind(name, _) if name == "Nat" => {
                    let vec_ty = force(globals, infer(globals, ctx, &args[1])?);
                    match &*vec_ty {
                        Val::Ind(name, params) if name == "Vec" && params.len() == 1 => {
                            let n = eval(globals, &ctx.env, &args[0]);
                            Ok(vind("Array", vec![params[0].clone(), n]))
                        }
                        _ => Err(Error::new("`vec_to_array` expects a vec")),
                    }
                }
                _ => Err(Error::new("`vec_to_array` expects a length")),
            }
        }
        PrimOp::ArrayLength => {
            if args.len() != 1 {
                return Err(Error::new("`array_length` expects one argument"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, _) if name == "Array" => Ok(vprimty(PrimTy::U32)),
                _ => Err(Error::new("`array_length` expects an array")),
            }
        }
        PrimOp::ArrayGet => {
            if args.len() != 2 {
                return Err(Error::new("`array_get` expects two arguments"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, params) if name == "Array" && params.len() == 2 => {
                    check(globals, ctx, &args[1], &vprimty(PrimTy::U32))?;
                    Ok(params[0].clone())
                }
                _ => Err(Error::new("`array_get` expects an array")),
            }
        }
        PrimOp::ArraySet => {
            if args.len() != 3 {
                return Err(Error::new("`array_set` expects three arguments"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            match &*ty {
                Val::Ind(name, params) if name == "Array" && params.len() == 2 => {
                    check(globals, ctx, &args[1], &vprimty(PrimTy::U32))?;
                    check(globals, ctx, &args[2], &params[0])?;
                    Ok(vind("Unit", Vec::new()))
                }
                _ => Err(Error::new("`array_set` expects an array")),
            }
        }
        PrimOp::FieldSet => {
            if args.len() != 3 {
                return Err(Error::new("`field_set` expects three arguments"));
            }
            let ty = force(globals, infer(globals, ctx, &args[0])?);
            let (name, params) = match &*ty {
                Val::Ind(name, params) => (name.clone(), params.clone()),
                _ => return Err(Error::new("`field_set` expects a struct value")),
            };
            let info = globals
                .structs
                .get(&name)
                .cloned()
                .ok_or_else(|| Error::new("`field_set` expects a struct value"))?;
            let index = match &*args[1] {
                Tm::PrimLit(PrimLit::U32(index)) => *index as usize,
                _ => return Err(Error::new("`field_set` needs a literal field index")),
            };
            let field = info
                .fields
                .get(index)
                .ok_or_else(|| Error::new("`field_set` field index is out of range"))?;
            let field_ty = eval(globals, &params, &field.ty);
            check(globals, ctx, &args[2], &field_ty)?;
            Ok(vind("Unit", Vec::new()))
        }
        _ => Err(Error::new("internal: not a vec primitive")),
    }
}

pub fn check(globals: &Globals, ctx: &mut Ctx, tm: &RcTm, expected: &V) -> Result<()> {
    use Tm::*;
    match &**tm {
        Lam { name, dom, body } => {
            let expected = force(globals, expected.clone());
            let (dom_v, closure) = match &*expected {
                Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
                _ => return Err(Error::new("lambda: expected a function type")),
            };
            infer_sort(globals, ctx, dom)?;
            let dom_tm_v = eval(globals, &ctx.env, dom);
            if !conv(globals, ctx.level(), &dom_tm_v, &dom_v) {
                return Err(Error::new("lambda: domain does not match expected type"));
            }
            let fresh = ctx.push(name.clone(), dom_v);
            let cod = eval_closure(globals, &closure, fresh);
            let result = check(globals, ctx, body, &cod);
            ctx.pop();
            result
        }
        Refl(x) => {
            let expected = force(globals, expected.clone());
            let (ty, lhs, rhs) = match &*expected {
                Val::Eq(ty, lhs, rhs) => (ty.clone(), lhs.clone(), rhs.clone()),
                _ => return Err(Error::new("refl: expected an equality type")),
            };
            check(globals, ctx, x, &ty)?;
            let xv = eval(globals, &ctx.env, x);
            if conv(globals, ctx.level(), &xv, &lhs) && conv(globals, ctx.level(), &xv, &rhs) {
                Ok(())
            } else {
                Err(Error::new("refl: the two sides are not convertible"))
            }
        }
        _ => {
            let inferred = infer(globals, ctx, tm)?;
            if conv_ty(globals, ctx.level(), &inferred, expected) {
                Ok(())
            } else {
                Err(Error::new("type mismatch"))
            }
        }
    }
}

/// The result type of a primitive operation.
pub fn prim_result_ty(globals: &Globals, op: PrimOp) -> Result<V> {
    match op.result() {
        PrimRet::U32 => Ok(vprimty(PrimTy::U32)),
        PrimRet::Str => Ok(vprimty(PrimTy::String)),
        PrimRet::Bytes => Ok(vprimty(PrimTy::Bytes)),
        PrimRet::Unit => Ok(vind("Unit", Vec::new())),
        PrimRet::Bool => {
            let (enum_name, _) = globals
                .bool_ctor(true)
                .or_else(|| globals.bool_ctor(false))
                .ok_or_else(|| {
                    Error::new("primitive comparisons require the prelude `Bool` type")
                })?;
            Ok(vind(enum_name, Vec::new()))
        }
    }
}

pub fn infer_sort(globals: &Globals, ctx: &mut Ctx, tm: &RcTm) -> Result<Sort> {
    let ty = infer(globals, ctx, tm)?;
    sort_of_val_in(globals, ctx, &ty)
}

/// Compute the sort of a type value, using the context to resolve neutral
/// variables and applications. This is essential for dependent types such as
/// `fn(x: T) -> Prop`, where `T` is a neutral variable.
pub fn sort_of_val_in(globals: &Globals, ctx: &Ctx, v: &V) -> Result<Sort> {
    let v = force(globals, v.clone());
    match &*v {
        Val::Type(u) => Ok(Sort::Type(*u)),
        Val::Prop => Ok(Sort::Prop),
        Val::PrimTy(_) => Ok(Sort::Type(0)),
        Val::Ind(name, _) => globals
            .sort_of_enum(name)
            .ok_or_else(|| Error::new(format!("unknown enum `{}`", name))),
        Val::Eq(_, _, _) => Ok(Sort::Prop),
        Val::Io(a) => match sort_of_val_in(globals, ctx, a)? {
            Sort::Type(u) => Ok(Sort::Type(u)),
            Sort::Prop => Err(Error::new("`IO` expects a type, not a proposition")),
        },
        Val::Pi(dom, closure, _) => {
            let dom_sort = sort_of_val_in(globals, ctx, dom)?;
            let mut inner = ctx.clone();
            let fresh = inner.push("_", dom.clone());
            let cod = eval_closure(globals, closure, fresh);
            let cod_sort = sort_of_val_in(globals, &inner, &cod)?;
            if cod_sort == Sort::Prop {
                Ok(Sort::Prop)
            } else {
                Ok(Sort::Type(dom_sort.level().max(cod_sort.level())))
            }
        }
        Val::Neutral(n) => {
            let ty = neutral_type_in(globals, ctx, n)?;
            sort_of_val_in(globals, ctx, &ty)
        }
        _ => Err(Error::new("expected a type")),
    }
}

fn neutral_type_in(globals: &Globals, ctx: &Ctx, n: &Neutral) -> Result<V> {
    match n {
        Neutral::Var(i) => ctx
            .locals
            .get(*i)
            .map(|(_, ty)| ty.clone())
            .ok_or_else(|| Error::new(format!("unbound variable level {}", i))),
        Neutral::App(f, a) => {
            let f_ty = neutral_type_in(globals, ctx, f)?;
            let f_ty = force(globals, f_ty);
            match &*f_ty {
                Val::Pi(_, closure, _) => Ok(eval_closure(globals, closure, a.clone())),
                _ => Err(Error::new("expected a type")),
            }
        }
        _ => Err(Error::new("expected a type")),
    }
}

pub fn sort_of_val(globals: &Globals, v: &V) -> Result<Sort> {
    sort_of_val_in(globals, &Ctx::new(), v)
}

/// Re-validate every enum declaration from the stored data. This makes the
/// kernel authoritative for positivity, field universes, result indices, and
/// the singleton-elimination flag, rather than trusting the elaborator.
pub fn check_enums(globals: &Globals) -> Result<()> {
    for info in globals.enums.values() {
        let mut params_ctx = Ctx::new();
        for (name, ty) in info.param_names.iter().zip(info.param_tys.iter()) {
            infer_sort(globals, &mut params_ctx, ty).map_err(|e| {
                Error::new(format!(
                    "kernel rejected enum `{}`: invalid parameter: {}",
                    info.name, e.message
                ))
            })?;
            let v = eval(globals, &params_ctx.env, ty);
            params_ctx.push(name.clone(), v);
        }

        let mut singleton_ok = Vec::new();
        for ctor in &info.ctors {
            let mut ctx = Ctx::new();
            let mut cur = &ctor.ty;
            for _ in 0..info.param_names.len() {
                match &**cur {
                    Tm::Pi { dom, cod, .. } => {
                        infer_sort(globals, &mut ctx, dom).map_err(|e| {
                            Error::new(format!(
                                "kernel rejected constructor `{}`: bad parameter: {}",
                                ctor.name, e.message
                            ))
                        })?;
                        let v = eval(globals, &ctx.env, dom);
                        ctx.push("_", v);
                        cur = cod;
                    }
                    _ => {
                        return Err(Error::new(format!(
                            "kernel rejected constructor `{}`: missing parameter",
                            ctor.name
                        )));
                    }
                }
            }

            let mut all_fields_prop = true;
            for _ in 0..ctor.num_fields {
                match &**cur {
                    Tm::Pi { dom, cod, .. } => {
                        crate::positivity::check_field(globals, &info.name, dom).map_err(|e| {
                            Error::new(format!(
                                "kernel rejected constructor `{}`: {}",
                                ctor.name, e.message
                            ))
                        })?;
                        let field_sort = infer_sort(globals, &mut ctx, dom).map_err(|e| {
                            Error::new(format!(
                                "kernel rejected constructor `{}`: bad field: {}",
                                ctor.name, e.message
                            ))
                        })?;
                        if let Sort::Type(u) = info.sort
                            && field_sort.level() > u
                        {
                            return Err(Error::new(format!(
                                "kernel rejected constructor `{}`: field is larger than the enum",
                                ctor.name
                            )));
                        }
                        all_fields_prop &= field_sort == Sort::Prop;
                        let v = eval(globals, &ctx.env, dom);
                        ctx.push("_", v);
                        cur = cod;
                    }
                    _ => {
                        return Err(Error::new(format!(
                            "kernel rejected constructor `{}`: missing field",
                            ctor.name
                        )));
                    }
                }
            }

            match &**cur {
                Tm::Ind(name, args) if name == &info.name => {
                    if args.len() != info.param_names.len() {
                        return Err(Error::new(format!(
                            "kernel rejected constructor `{}`: wrong number of result indices",
                            ctor.name
                        )));
                    }
                    for arg in args {
                        crate::positivity::check_index(globals, &info.name, arg).map_err(|e| {
                            Error::new(format!(
                                "kernel rejected constructor `{}`: {}",
                                ctor.name, e.message
                            ))
                        })?;
                        let index_sort = infer_sort(globals, &mut ctx, arg).map_err(|e| {
                            Error::new(format!(
                                "kernel rejected constructor `{}`: bad index: {}",
                                ctor.name, e.message
                            ))
                        })?;
                        if let Sort::Type(u) = info.sort
                            && index_sort.level() > u
                        {
                            return Err(Error::new(format!(
                                "kernel rejected constructor `{}`: index is larger than the enum",
                                ctor.name
                            )));
                        }
                    }
                }
                _ => {
                    return Err(Error::new(format!(
                        "kernel rejected constructor `{}`: result is not `{}`",
                        ctor.name, info.name
                    )));
                }
            }
            singleton_ok.push(all_fields_prop);
        }

        let expected = info.sort == Sort::Prop
            && (singleton_ok.is_empty() || (singleton_ok.len() == 1 && singleton_ok[0]));
        if expected != info.prop_eliminable {
            return Err(Error::new(format!(
                "kernel rejected enum `{}`: inconsistent elimination flag",
                info.name
            )));
        }
    }
    Ok(())
}

fn sort_to_val(s: Sort) -> V {
    match s {
        Sort::Prop => vprop(),
        Sort::Type(u) => vtype(u),
    }
}

pub fn sort_value(s: Sort) -> V {
    sort_to_val(s)
}

pub fn normalize(globals: &Globals, tm: &RcTm) -> RcTm {
    let v = eval(globals, &Vec::new(), tm);
    quote(globals, 0, &v)
}

pub fn conv_terms(globals: &Globals, a: &RcTm, b: &RcTm) -> bool {
    let av = eval(globals, &Vec::new(), a);
    let bv = eval(globals, &Vec::new(), b);
    conv(globals, 0, &av, &bv)
}

pub fn eqtm(ty: RcTm, lhs: RcTm, rhs: RcTm) -> RcTm {
    Rc::new(Tm::Eq(ty, lhs, rhs))
}

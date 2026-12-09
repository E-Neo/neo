use std::cell::RefCell;
use std::rc::Rc;

use crate::core::{Branch, PrimLit, PrimOp, PrimOutcome, PrimRet, RcTm};
use crate::env::{GlobalDef, Globals};
use crate::value::*;

pub fn eval(globals: &Globals, env: &Env, tm: &RcTm) -> V {
    use crate::core::Tm::*;
    match &**tm {
        Var(i) => {
            let n = env.len();
            env[n - 1 - i].clone()
        }
        Const(name) => match globals.defs.get(name) {
            Some(GlobalDef::Ctor {
                enum_name, index, ..
            }) => vctor(enum_name.clone(), *index, Vec::new()),
            _ => vglob(name.clone()),
        },
        VecLit(items) => Rc::new(Val::Vec(Rc::new(RefCell::new(
            items.iter().map(|t| eval(globals, env, t)).collect(),
        )))),
        TupTy(items) => vtup_ty(items.iter().map(|t| eval(globals, env, t)).collect()),
        Tup(items) => vtup(items.iter().map(|t| eval(globals, env, t)).collect()),
        Proj(scrut, index) => vproj(globals, eval(globals, env, scrut), *index),
        Type(u) => vtype(*u),
        Prop => vprop(),
        PrimTy(t) => vprimty(*t),
        PrimLit(lit) => vprimlit(lit.clone()),
        PrimOp(op, args) => {
            let args: Vec<V> = args.iter().map(|a| eval(globals, env, a)).collect();
            reduce_prim(globals, *op, &args)
        }
        Io(t) => vio(eval(globals, env, t)),
        IoPure(v) => vpure(eval(globals, env, v)),
        IoBind { m, k } => vbind(eval(globals, env, m), eval(globals, env, k)),
        Extern { name, args } => {
            let args: Vec<V> = args.iter().map(|a| eval(globals, env, a)).collect();
            match globals.get_extern(name) {
                Some(info) => vextern(name.clone(), info.import.clone(), args),
                None => vglob(name.clone()),
            }
        }
        Pi {
            dom, cod, implicit, ..
        } => {
            let dom_v = eval(globals, env, dom);
            let closure = Closure {
                dom: None,
                env: env.clone(),
                body: cod.clone(),
            };
            vpi(dom_v, closure, *implicit)
        }
        Lam { dom, body, .. } => {
            let closure = Closure {
                dom: Some(dom.clone()),
                env: env.clone(),
                body: body.clone(),
            };
            vlam(closure)
        }
        App(f, a) => {
            let fv = eval(globals, env, f);
            let av = eval(globals, env, a);
            vapp(globals, fv, av)
        }
        Ind(name, args) => {
            let args = args.iter().map(|a| eval(globals, env, a)).collect();
            vind(name.clone(), args)
        }
        Ctor(enum_name, index, args) => {
            let args: Vec<V> = args.iter().map(|a| eval(globals, env, a)).collect();
            if globals.structs.contains_key(enum_name) {
                let num_params = globals
                    .get_ctor_info(enum_name, *index)
                    .map_or(0, |c| c.num_params);
                let mut args = args;
                let fields = args.split_off(num_params);
                vrec(enum_name.clone(), *index, args, fields)
            } else {
                vctor(enum_name.clone(), *index, args)
            }
        }
        Match {
            motive,
            scrut,
            branches,
        } => {
            let scrut_v = eval(globals, env, scrut);
            let forced = force(globals, scrut_v.clone());
            match &*forced {
                Val::Ctor(enum_name, index, args) => {
                    let branch = match branches.get(*index) {
                        Some(b) if !b.impossible => b,
                        _ => {
                            return vneutral(Neutral::Match {
                                env: env.clone(),
                                motive: motive.clone(),
                                scrut: forced.clone(),
                                branches: branches.clone(),
                            });
                        }
                    };
                    let field_count = branch.binders;
                    let mut env2 = env.clone();
                    let start = args.len().saturating_sub(field_count);
                    for v in &args[start..] {
                        env2.push(v.clone());
                    }
                    let _ = enum_name;
                    eval(globals, &env2, &branch.body)
                }
                Val::Rec { index, fields, .. } => {
                    let branch = match branches.get(*index) {
                        Some(b) if !b.impossible => b,
                        _ => {
                            return vneutral(Neutral::Match {
                                env: env.clone(),
                                motive: motive.clone(),
                                scrut: forced.clone(),
                                branches: branches.clone(),
                            });
                        }
                    };
                    let fields = fields.borrow();
                    let start = fields.len().saturating_sub(branch.binders);
                    let mut env2 = env.clone();
                    env2.extend(fields[start..].iter().cloned());
                    eval(globals, &env2, &branch.body)
                }
                _ => vneutral(Neutral::Match {
                    env: env.clone(),
                    motive: motive.clone(),
                    scrut: forced,
                    branches: branches.clone(),
                }),
            }
        }
        Eq(ty, lhs, rhs) => {
            let ty = eval(globals, env, ty);
            let lhs = eval(globals, env, lhs);
            let rhs = eval(globals, env, rhs);
            veq(ty, lhs, rhs)
        }
        Refl(x) => {
            let x = eval(globals, env, x);
            vrefl(x)
        }
        J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            let proof_v = eval(globals, env, proof);
            let forced = force(globals, proof_v.clone());
            match &*forced {
                Val::Refl(_) => eval(globals, env, refl_case),
                _ => vneutral(Neutral::J {
                    env: env.clone(),
                    ty: ty.clone(),
                    lhs: lhs.clone(),
                    rhs: rhs.clone(),
                    proof: forced,
                    motive: motive.clone(),
                    refl_case: refl_case.clone(),
                }),
            }
        }
    }
}

pub fn eval_closure(globals: &Globals, closure: &Closure, arg: V) -> V {
    let mut env = closure.env.clone();
    env.push(arg);
    eval(globals, &env, &closure.body)
}

/// Force every argument, preserving the old neutral representation on the
/// stuck paths.
fn force_all(globals: &Globals, args: &[V]) -> Vec<V> {
    args.iter().map(|a| force(globals, a.clone())).collect()
}

/// Reduce a primitive operation whose arguments are already values. The
/// operation reduces when every argument is a literal of the expected type;
/// otherwise it stays neutral.
pub fn reduce_prim(globals: &Globals, op: PrimOp, args: &[V]) -> V {
    if matches!(op, PrimOp::Clone) {
        return match args.first() {
            Some(value) => deep_clone(globals, value),
            None => vprimop(op, force_all(globals, args)),
        };
    }
    if matches!(op, PrimOp::StrIntern) {
        return match args.first().map(|v| force(globals, v.clone())) {
            Some(v) => match &*v {
                Val::PrimLit(PrimLit::Str(bytes)) => {
                    let id = globals.symbols.borrow_mut().intern(bytes);
                    vprimlit(PrimLit::U32(id))
                }
                _ => vprimop(op, force_all(globals, args)),
            },
            None => vprimop(op, force_all(globals, args)),
        };
    }
    if matches!(op, PrimOp::StrFromId) {
        return match args.first().map(|v| force(globals, v.clone())) {
            Some(v) => match &*v {
                Val::PrimLit(PrimLit::U32(id)) => match globals.symbols.borrow().get(*id) {
                    Some(bytes) => vprimlit(PrimLit::Str(bytes)),
                    None => vprimlit(PrimLit::Str(Rc::from(&[][..]))),
                },
                _ => vprimop(op, force_all(globals, args)),
            },
            None => vprimop(op, force_all(globals, args)),
        };
    }
    if matches!(op, PrimOp::FieldSet) {
        return reduce_field_set(globals, op, args);
    }
    if op.is_compiler_intrinsic() {
        return vctor("Unit", 0, Vec::new());
    }
    if matches!(
        op,
        PrimOp::VecFromList
            | PrimOp::VecLength
            | PrimOp::VecGet
            | PrimOp::VecPush
            | PrimOp::VecSet
            | PrimOp::VecTruncate
            | PrimOp::VecLengthNat
            | PrimOp::VecToArray
            | PrimOp::ArrayLength
            | PrimOp::ArrayGet
            | PrimOp::ArraySet
    ) {
        return reduce_vec(globals, op, args);
    }
    let forced = force_all(globals, args);
    let literals: Option<Vec<PrimLit>> = forced
        .iter()
        .map(|v| match &**v {
            Val::PrimLit(lit) => Some(lit.clone()),
            _ => None,
        })
        .collect();
    if let Some(literals) = literals
        && op.accepts(&literals)
        && let Some(value) = prim_outcome(globals, op.result(), op.apply(&literals))
    {
        return value;
    }
    vprimop(op, forced)
}

fn reduce_field_set(globals: &Globals, op: PrimOp, args: &[V]) -> V {
    let base = args.first().map(|v| force(globals, v.clone()));
    let index = args.get(1).map(|v| force(globals, v.clone()));
    match (base, index, args.get(2)) {
        (Some(base), Some(index), Some(value)) => match (&*base, &*index) {
            (Val::Rec { fields, .. }, Val::PrimLit(PrimLit::U32(i))) => {
                let mut fields = fields.borrow_mut();
                match fields.get_mut(*i as usize) {
                    Some(slot) => {
                        *slot = value.clone();
                        vctor("Unit", 0, Vec::new())
                    }
                    None => vprimop(op, force_all(globals, args)),
                }
            }
            _ => vprimop(op, force_all(globals, args)),
        },
        _ => vprimop(op, force_all(globals, args)),
    }
}

fn deep_clone(globals: &Globals, value: &V) -> V {
    let v = force(globals, value.clone());
    match &*v {
        Val::PrimLit(lit) => vprimlit(lit.clone()),
        Val::Ctor(name, index, args) => vctor(
            name.clone(),
            *index,
            args.iter().map(|a| deep_clone(globals, a)).collect(),
        ),
        Val::Rec {
            enum_name,
            index,
            params,
            fields,
        } => vrec(
            enum_name.clone(),
            *index,
            params.iter().map(|a| deep_clone(globals, a)).collect(),
            fields
                .borrow()
                .iter()
                .map(|a| deep_clone(globals, a))
                .collect(),
        ),
        Val::Ind(name, args) => vind(
            name.clone(),
            args.iter().map(|a| deep_clone(globals, a)).collect(),
        ),
        Val::Vec(items) => Rc::new(Val::Vec(Rc::new(RefCell::new(
            items
                .borrow()
                .iter()
                .map(|a| deep_clone(globals, a))
                .collect(),
        )))),
        Val::Tup(items) => vtup(items.iter().map(|a| deep_clone(globals, a)).collect()),
        Val::TupTy(items) => vtup_ty(items.iter().map(|a| deep_clone(globals, a)).collect()),
        Val::Refl(a) => vrefl(deep_clone(globals, a)),
        Val::Eq(t, l, r) => veq(
            deep_clone(globals, t),
            deep_clone(globals, l),
            deep_clone(globals, r),
        ),
        _ => v.clone(),
    }
}

fn list_to_vec(globals: &Globals, value: &V) -> Option<Vec<V>> {
    let mut out: Vec<V> = Vec::new();
    let mut current = force(globals, value.clone());
    loop {
        match &*current {
            Val::Ctor(name, 0, args) if name == "List" && args.len() == 1 => {
                return Some(out);
            }
            Val::Ctor(name, 1, args) if name == "List" && args.len() == 3 => {
                out.push(args[1].clone());
                current = force(globals, args[2].clone());
            }
            _ => return None,
        }
    }
}

fn reduce_vec(globals: &Globals, op: PrimOp, args: &[V]) -> V {
    match op {
        PrimOp::VecFromList => match args.first().and_then(|v| list_to_vec(globals, v)) {
            Some(elements) => Rc::new(Val::Vec(Rc::new(RefCell::new(elements)))),
            None => vprimop(op, force_all(globals, args)),
        },
        PrimOp::VecLength => match args.first().map(|v| force(globals, v.clone())) {
            Some(v) => match &*v {
                Val::Vec(elements) => vprimlit(PrimLit::U32(elements.borrow().len() as u32)),
                _ => vprimop(op, force_all(globals, args)),
            },
            None => vprimop(op, force_all(globals, args)),
        },
        PrimOp::VecGet => {
            let vec = args.first().map(|v| force(globals, v.clone()));
            let index = args.get(1).map(|v| force(globals, v.clone()));
            match (vec, index) {
                (Some(vec), Some(index)) => match (&*vec, &*index) {
                    (Val::Vec(elements), Val::PrimLit(PrimLit::U32(i))) => {
                        match elements.borrow().get(*i as usize) {
                            Some(element) => element.clone(),
                            None => vprimop(op, force_all(globals, args)),
                        }
                    }
                    _ => vprimop(op, force_all(globals, args)),
                },
                _ => vprimop(op, force_all(globals, args)),
            }
        }
        PrimOp::VecPush => {
            let vec = args.first().map(|v| force(globals, v.clone()));
            match (vec, args.get(1)) {
                (Some(vec), Some(value)) => match &*vec {
                    Val::Vec(elements) => {
                        elements.borrow_mut().push(force(globals, value.clone()));
                        vctor("Unit", 0, Vec::new())
                    }
                    _ => vprimop(op, force_all(globals, args)),
                },
                _ => vprimop(op, force_all(globals, args)),
            }
        }
        PrimOp::VecTruncate => {
            let vec = args.first().map(|v| force(globals, v.clone()));
            let len = args.get(1).map(|v| force(globals, v.clone()));
            match (vec, len) {
                (Some(vec), Some(len)) => match (&*vec, &*len) {
                    (Val::Vec(elements), Val::PrimLit(PrimLit::U32(n))) => {
                        let mut elements = elements.borrow_mut();
                        if (*n as usize) < elements.len() {
                            elements.truncate(*n as usize);
                        }
                        vctor("Unit", 0, Vec::new())
                    }
                    _ => vprimop(op, force_all(globals, args)),
                },
                _ => vprimop(op, force_all(globals, args)),
            }
        }
        PrimOp::VecSet => {
            let vec = args.first().map(|v| force(globals, v.clone()));
            match (vec, args.get(1), args.get(2)) {
                (Some(vec), Some(index), Some(value)) => match (&*vec, &**index) {
                    (Val::Vec(elements), Val::PrimLit(PrimLit::U32(i))) => {
                        let mut elements = elements.borrow_mut();
                        match elements.get_mut(*i as usize) {
                            Some(slot) => {
                                *slot = value.clone();
                                vctor("Unit", 0, Vec::new())
                            }
                            None => vprimop(op, force_all(globals, args)),
                        }
                    }
                    _ => vprimop(op, force_all(globals, args)),
                },
                _ => vprimop(op, force_all(globals, args)),
            }
        }
        PrimOp::VecLengthNat => match args.first().map(|v| force(globals, v.clone())) {
            Some(v) => match &*v {
                Val::Vec(elements) => vnat_from_usize(elements.borrow().len()),
                _ => vprimop(op, force_all(globals, args)),
            },
            None => vprimop(op, force_all(globals, args)),
        },
        PrimOp::VecToArray => match args.get(1).map(|v| force(globals, v.clone())) {
            Some(v) => match &*v {
                Val::Vec(_) => v.clone(),
                _ => vprimop(op, force_all(globals, args)),
            },
            None => vprimop(op, force_all(globals, args)),
        },
        PrimOp::ArrayLength => match args.first().map(|v| force(globals, v.clone())) {
            Some(v) => match &*v {
                Val::Vec(elements) => vprimlit(PrimLit::U32(elements.borrow().len() as u32)),
                _ => vprimop(op, force_all(globals, args)),
            },
            None => vprimop(op, force_all(globals, args)),
        },
        PrimOp::ArrayGet => {
            let array = args.first().map(|v| force(globals, v.clone()));
            let index = args.get(1).map(|v| force(globals, v.clone()));
            match (array, index) {
                (Some(array), Some(index)) => match (&*array, &*index) {
                    (Val::Vec(elements), Val::PrimLit(PrimLit::U32(i))) => {
                        match elements.borrow().get(*i as usize) {
                            Some(element) => element.clone(),
                            None => vprimop(op, force_all(globals, args)),
                        }
                    }
                    _ => vprimop(op, force_all(globals, args)),
                },
                _ => vprimop(op, force_all(globals, args)),
            }
        }
        PrimOp::ArraySet => {
            let array = args.first().map(|v| force(globals, v.clone()));
            match (array, args.get(1), args.get(2)) {
                (Some(array), Some(index), Some(value)) => match (&*array, &**index) {
                    (Val::Vec(elements), Val::PrimLit(PrimLit::U32(i))) => {
                        let mut elements = elements.borrow_mut();
                        match elements.get_mut(*i as usize) {
                            Some(slot) => {
                                *slot = value.clone();
                                vctor("Unit", 0, Vec::new())
                            }
                            None => vprimop(op, force_all(globals, args)),
                        }
                    }
                    _ => vprimop(op, force_all(globals, args)),
                },
                _ => vprimop(op, force_all(globals, args)),
            }
        }
        _ => vprimop(op, force_all(globals, args)),
    }
}

fn vnat_from_usize(count: usize) -> V {
    let mut value = vctor("Nat", 0, Vec::new());
    for _ in 0..count {
        value = vctor("Nat", 1, vec![value]);
    }
    value
}

fn prim_outcome(globals: &Globals, result: PrimRet, outcome: PrimOutcome) -> Option<V> {
    if result == PrimRet::Unit {
        return Some(vctor("Unit", 0, Vec::new()));
    }
    match outcome {
        PrimOutcome::U32(n) => Some(vprimlit(PrimLit::U32(n))),
        PrimOutcome::Bool(flag) => {
            let (enum_name, index) = globals.bool_ctor(flag)?;
            Some(vctor(enum_name, index, Vec::new()))
        }
        PrimOutcome::Bytes(bytes) => {
            let lit = if result == PrimRet::Str {
                PrimLit::Str(bytes)
            } else {
                PrimLit::Bytes(bytes)
            };
            Some(vprimlit(lit))
        }
    }
}

pub fn apply_pi(globals: &Globals, pi: V, arg: V) -> Option<V> {
    let pi = force(globals, pi);
    match &*pi {
        Val::Pi(_, closure, _) => Some(eval_closure(globals, closure, arg)),
        _ => None,
    }
}

pub fn force(globals: &Globals, v: V) -> V {
    match &*v {
        Val::Glob(name) => {
            if let Some(body) = globals.get_fn_body(name) {
                eval(globals, &Vec::new(), body)
            } else {
                v.clone()
            }
        }
        _ => v.clone(),
    }
}

pub fn vapp(globals: &Globals, f: V, a: V) -> V {
    let f = force(globals, f);
    match &*f {
        Val::Lam(closure) => eval_closure(globals, closure, a),
        Val::Glob(name) => {
            if let Some(body) = globals.get_fn_body(name) {
                let unfolded = eval(globals, &Vec::new(), body);
                vapp(globals, unfolded, a)
            } else {
                vneutral(Neutral::App(Rc::new(Neutral::Global(name.clone())), a))
            }
        }
        Val::Ctor(enum_name, index, args) => {
            let arity = globals.ctor_arity(enum_name, *index).unwrap_or(args.len());
            if args.len() < arity {
                let mut args = args.clone();
                args.push(a);
                vctor(enum_name.clone(), *index, args)
            } else {
                f.clone()
            }
        }
        Val::Rec {
            enum_name,
            index,
            fields,
            ..
        } => {
            let max_fields = globals
                .get_ctor_info(enum_name, *index)
                .map_or(0, |ctor| ctor.num_fields);
            if fields.borrow().len() < max_fields {
                fields.borrow_mut().push(a);
            }
            f.clone()
        }
        Val::Neutral(n) => vneutral(Neutral::App(n.clone(), a)),
        _ => f.clone(),
    }
}

/// Project component `index` out of a tuple value, staying neutral when the
/// tuple is not yet known.
pub fn vproj(globals: &Globals, value: V, index: usize) -> V {
    let value = force(globals, value);
    match &*value {
        Val::Tup(items) => items.get(index).cloned().unwrap_or_else(|| value.clone()),
        Val::Neutral(n) => vneutral(Neutral::Proj(n.clone(), index)),
        _ => value.clone(),
    }
}

/// Reduce a match whose scrutinee is already a value.
pub fn reduce_match(
    globals: &Globals,
    env: &Env,
    motive: &RcTm,
    scrut: &V,
    branches: &[Branch],
) -> V {
    let forced = force(globals, scrut.clone());
    match &*forced {
        Val::Ctor(enum_name, index, args) => {
            let branch = match branches.get(*index) {
                Some(b) if !b.impossible => b,
                _ => {
                    return vneutral(Neutral::Match {
                        env: env.clone(),
                        motive: motive.clone(),
                        scrut: forced,
                        branches: branches.to_vec(),
                    });
                }
            };
            let num_params = globals
                .get_enum(enum_name)
                .and_then(|e| e.ctors.get(*index))
                .map(|c| c.num_params)
                .unwrap_or(0);
            let mut env2 = env.clone();
            env2.extend(args[num_params.min(args.len())..].iter().cloned());
            eval(globals, &env2, &branch.body)
        }
        Val::Rec { index, fields, .. } => {
            let branch = match branches.get(*index) {
                Some(b) if !b.impossible => b,
                _ => {
                    return vneutral(Neutral::Match {
                        env: env.clone(),
                        motive: motive.clone(),
                        scrut: forced,
                        branches: branches.to_vec(),
                    });
                }
            };
            let fields = fields.borrow();
            let start = fields.len().saturating_sub(branch.binders);
            let mut env2 = env.clone();
            env2.extend(fields[start..].iter().cloned());
            eval(globals, &env2, &branch.body)
        }
        _ => vneutral(Neutral::Match {
            env: env.clone(),
            motive: motive.clone(),
            scrut: forced,
            branches: branches.to_vec(),
        }),
    }
}

/// The term arguments of an equality elimination.
pub struct JArgs<'a> {
    pub ty: &'a RcTm,
    pub lhs: &'a RcTm,
    pub rhs: &'a RcTm,
    pub motive: &'a RcTm,
    pub refl_case: &'a RcTm,
}

/// Reduce an equality elimination whose proof is already a value.
pub fn reduce_j(globals: &Globals, env: &Env, proof: &V, args: &JArgs<'_>) -> V {
    let forced = force(globals, proof.clone());
    match &*forced {
        Val::Refl(_) => eval(globals, env, args.refl_case),
        _ => vneutral(Neutral::J {
            env: env.clone(),
            ty: args.ty.clone(),
            lhs: args.lhs.clone(),
            rhs: args.rhs.clone(),
            proof: forced,
            motive: args.motive.clone(),
            refl_case: args.refl_case.clone(),
        }),
    }
}

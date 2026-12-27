use std::cell::Cell;
use std::rc::Rc;

use crate::env::Globals;
use crate::eval::{eval_closure, force, vapp};
use crate::value::*;

thread_local! {
    static MATCH_CONV_DEPTH: Cell<usize> = const { Cell::new(0) };
}

pub fn conv(globals: &Globals, level: usize, a: &V, b: &V) -> bool {
    let a = force(globals, a.clone());
    let b = force(globals, b.clone());
    if Rc::ptr_eq(&a, &b) {
        return true;
    }
    match (&*a, &*b) {
        (Val::Type(u), Val::Type(v)) => u == v,
        (Val::Prop, Val::Prop) => true,
        (Val::PrimTy(a), Val::PrimTy(b)) => a == b,
        (Val::PrimLit(a), Val::PrimLit(b)) => a == b,
        (Val::Pi(da, ca, _), Val::Pi(db, cb, _)) => {
            if !conv(globals, level, da, db) {
                return false;
            }
            let fresh = vvar(level);
            let ca = eval_closure(globals, ca, fresh.clone());
            let cb = eval_closure(globals, cb, fresh);
            conv(globals, level + 1, &ca, &cb)
        }
        (Val::Lam(ca), Val::Lam(cb)) => {
            let fresh = vvar(level);
            let a = eval_closure(globals, ca, fresh.clone());
            let b = eval_closure(globals, cb, fresh);
            conv(globals, level + 1, &a, &b)
        }
        (Val::Lam(ca), _) => {
            let fresh = vvar(level);
            let a = eval_closure(globals, ca, fresh.clone());
            let b = vapp(globals, b.clone(), fresh);
            conv(globals, level + 1, &a, &b)
        }
        (_, Val::Lam(cb)) => {
            let fresh = vvar(level);
            let a = vapp(globals, a.clone(), fresh.clone());
            let b = eval_closure(globals, cb, fresh);
            conv(globals, level + 1, &a, &b)
        }
        (Val::Neutral(na), Val::Neutral(nb)) => conv_neutral(globals, level, na, nb),
        (Val::Glob(a), Val::Glob(b)) => a == b,
        (Val::Glob(a), Val::Neutral(n)) | (Val::Neutral(n), Val::Glob(a)) => {
            matches!(&**n, Neutral::Global(b) if a == b)
        }
        (Val::Ind(na, aa), Val::Ind(nb, ab)) => {
            na == nb
                && aa.len() == ab.len()
                && aa
                    .iter()
                    .zip(ab.iter())
                    .all(|(x, y)| conv(globals, level, x, y))
        }
        (Val::Ctor(ea, ia, aa), Val::Ctor(eb, ib, ab)) => {
            ea == eb
                && ia == ib
                && aa.len() == ab.len()
                && aa
                    .iter()
                    .zip(ab.iter())
                    .all(|(x, y)| conv(globals, level, x, y))
        }
        (
            Val::Rec {
                enum_name: ea,
                index: ia,
                params: pa,
                fields: fa,
            },
            Val::Rec {
                enum_name: eb,
                index: ib,
                params: pb,
                fields: fb,
            },
        ) => {
            ea == eb
                && ia == ib
                && conv_slices(globals, level, pa, pb)
                && conv_slices(globals, level, &fa.borrow(), &fb.borrow())
        }
        (
            Val::Rec {
                enum_name: ea,
                index: ia,
                params: pa,
                fields: fa,
            },
            Val::Ctor(eb, ib, ab),
        ) if ea == eb && ia == ib && ab.len() == pa.len() + fa.borrow().len() => {
            let num_params = pa.len();
            conv_slices(globals, level, pa, &ab[..num_params])
                && conv_slices(globals, level, &fa.borrow(), &ab[num_params..])
        }
        (
            Val::Ctor(ea, ia, aa),
            Val::Rec {
                enum_name: eb,
                index: ib,
                params: pb,
                fields: fb,
            },
        ) if ea == eb && ia == ib && aa.len() == pb.len() + fb.borrow().len() => {
            let num_params = pb.len();
            conv_slices(globals, level, &aa[..num_params], pb)
                && conv_slices(globals, level, &aa[num_params..], &fb.borrow())
        }
        (Val::TupTy(aa), Val::TupTy(ab)) | (Val::Tup(aa), Val::Tup(ab)) => {
            aa.len() == ab.len()
                && aa
                    .iter()
                    .zip(ab.iter())
                    .all(|(x, y)| conv(globals, level, x, y))
        }
        (Val::Eq(ta, la, ra), Val::Eq(tb, lb, rb)) => {
            conv(globals, level, ta, tb)
                && conv(globals, level, la, lb)
                && conv(globals, level, ra, rb)
        }
        (Val::Refl(a), Val::Refl(b)) => conv(globals, level, a, b),
        (Val::Io(a), Val::Io(b)) => conv(globals, level, a, b),
        (Val::Action(a), Val::Action(b)) => conv_action(globals, level, a, b),
        _ => false,
    }
}

fn conv_slices(globals: &Globals, level: usize, a: &[V], b: &[V]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| conv(globals, level, x, y))
}

fn conv_action(globals: &Globals, level: usize, a: &Action, b: &Action) -> bool {
    match (a, b) {
        (Action::Pure(x), Action::Pure(y)) => conv(globals, level, x, y),
        (Action::Bind(m1, k1), Action::Bind(m2, k2)) => {
            conv(globals, level, m1, m2) && conv(globals, level, k1, k2)
        }
        (
            Action::Extern {
                import: i1,
                args: a1,
                ..
            },
            Action::Extern {
                import: i2,
                args: a2,
                ..
            },
        ) => {
            i1 == i2
                && a1.len() == a2.len()
                && a1.iter().zip(a2).all(|(x, y)| conv(globals, level, x, y))
        }
        _ => false,
    }
}

pub fn conv_ty(globals: &Globals, level: usize, a: &V, b: &V) -> bool {
    let a = force(globals, a.clone());
    let b = force(globals, b.clone());
    if Rc::ptr_eq(&a, &b) {
        return true;
    }
    match (&*a, &*b) {
        (Val::Type(u), Val::Type(v)) => u <= v,
        (Val::Prop, Val::Prop) => true,
        (Val::Pi(da, ca, _), Val::Pi(db, cb, _)) => {
            if !conv(globals, level, da, db) {
                return false;
            }
            let fresh = vvar(level);
            let ca = eval_closure(globals, ca, fresh.clone());
            let cb = eval_closure(globals, cb, fresh);
            conv_ty(globals, level + 1, &ca, &cb)
        }
        (Val::Ind(na, aa), Val::Ind(nb, ab)) => {
            na == nb
                && aa.len() == ab.len()
                && aa
                    .iter()
                    .zip(ab.iter())
                    .all(|(x, y)| conv(globals, level, x, y))
        }
        _ => conv(globals, level, &a, &b),
    }
}

fn conv_neutral(globals: &Globals, level: usize, a: &Neutral, b: &Neutral) -> bool {
    if std::ptr::eq(a, b) {
        return true;
    }
    match (a, b) {
        (Neutral::Var(i), Neutral::Var(j)) => i == j,
        (Neutral::Global(x), Neutral::Global(y)) => x == y,
        (Neutral::PrimOp(o1, a1), Neutral::PrimOp(o2, a2)) => {
            o1 == o2
                && a1.len() == a2.len()
                && a1.iter().zip(a2).all(|(x, y)| conv(globals, level, x, y))
        }
        (Neutral::App(f, x), Neutral::App(g, y)) => {
            conv_neutral(globals, level, f, g) && conv(globals, level, x, y)
        }
        (Neutral::Proj(n, i), Neutral::Proj(m, j)) => i == j && conv_neutral(globals, level, n, m),
        (
            Neutral::Match {
                env: ea,
                motive: ma,
                scrut: sa,
                branches: ba,
            },
            Neutral::Match {
                env: eb,
                motive: mb,
                scrut: sb,
                branches: bb,
            },
        ) => {
            if ba.len() != bb.len() {
                return false;
            }
            if !conv(globals, level, sa, sb) {
                return false;
            }
            let norm = 1_000_000 + ea.len().max(eb.len());
            let ma_n = crate::quote::quote_open(globals, norm, ea, ma);
            let mb_n = crate::quote::quote_open(globals, norm, eb, mb);
            if !crate::core::same_tm(&ma_n, &mb_n) {
                return false;
            }
            for (x, y) in ba.iter().zip(bb.iter()) {
                if x.ctor != y.ctor || x.binders != y.binders || x.impossible != y.impossible {
                    return false;
                }
                if x.impossible {
                    continue;
                }
                let depth = MATCH_CONV_DEPTH.with(|d| d.get());
                let matched = if depth < 32 {
                    MATCH_CONV_DEPTH.with(|d| d.set(depth + 1));
                    let mut ea2 = ea.clone();
                    let mut eb2 = eb.clone();
                    for k in 0..x.binders {
                        let fresh = vvar(level + k);
                        ea2.push(fresh.clone());
                        eb2.push(fresh);
                    }
                    let va = crate::eval::eval(globals, &ea2, &x.body);
                    let vb = crate::eval::eval(globals, &eb2, &y.body);
                    let result = conv(globals, level + x.binders, &va, &vb);
                    MATCH_CONV_DEPTH.with(|d| d.set(depth));
                    result
                } else {
                    let na =
                        crate::quote::quote_open_binders(globals, norm, ea, x.binders, &x.body);
                    let nb =
                        crate::quote::quote_open_binders(globals, norm, eb, y.binders, &y.body);
                    crate::core::same_tm(&na, &nb)
                };
                if !matched {
                    return false;
                }
            }
            true
        }
        (
            Neutral::J {
                env: ea,
                ty: ta,
                lhs: la,
                rhs: ra,
                proof: pa,
                motive: rta,
                refl_case: rca,
            },
            Neutral::J {
                env: eb,
                ty: tb,
                lhs: lb,
                rhs: rb,
                proof: pb,
                motive: rtb,
                refl_case: rcb,
            },
        ) => {
            let norm = 1_000_000 + ea.len().max(eb.len());
            let open = |env, tm| crate::quote::quote_open(globals, norm, env, tm);
            conv(globals, level, pa, pb)
                && crate::core::same_tm(&open(ea, ta), &open(eb, tb))
                && crate::core::same_tm(&open(ea, la), &open(eb, lb))
                && crate::core::same_tm(&open(ea, ra), &open(eb, rb))
                && crate::core::same_tm(&open(ea, rta), &open(eb, rtb))
                && crate::core::same_tm(&open(ea, rca), &open(eb, rcb))
        }
        _ => false,
    }
}

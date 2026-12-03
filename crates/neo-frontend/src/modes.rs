//! Surface-level checking of `&` / `&mut` / owned argument modes.
//!
//! Borrows are call-scoped: this pass only checks direct calls to known
//! functions. It does not model references as first-class values.

use std::collections::{HashMap, HashSet};

use neo_common::error::{Error, Result};

use crate::surface::{Block, Expr, FnDecl, Item, ParamMode, Pattern, Program, Stmt};

#[derive(Default)]
struct FnModes {
    by_name: HashMap<String, Vec<ParamMode>>,
}

impl FnModes {
    fn insert(&mut self, name: String, params: &[crate::surface::Param]) {
        let modes: Vec<ParamMode> = params.iter().map(|p| p.mode).collect();
        self.by_name
            .entry(name.clone())
            .or_insert_with(|| modes.clone());
        if let Some(short) = name.rsplit("::").next() {
            self.by_name.entry(short.to_string()).or_insert(modes);
        }
    }

    fn get(&self, name: &str) -> Option<&Vec<ParamMode>> {
        self.by_name.get(name)
    }
}

pub fn check_program(program: &Program) -> Result<()> {
    let mut fns = FnModes::default();
    collect_items(&program.items, "", &mut fns);

    check_items(&program.items, &fns)
}

fn check_items(items: &[Item], fns: &FnModes) -> Result<()> {
    for item in items {
        match item {
            Item::Fn(f) => check_fn(f, fns)?,
            Item::Mod(m) => {
                if let Some(items) = &m.items {
                    check_items(items, fns)?;
                }
            }
            Item::Impl(i) => {
                for f in &i.methods {
                    check_fn(f, fns)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn collect_items(items: &[Item], prefix: &str, fns: &mut FnModes) {
    for item in items {
        match item {
            Item::Fn(f) => fns.insert(format!("{prefix}{}", f.name), &f.params),
            Item::Mod(m) => {
                if let Some(items) = &m.items {
                    let next = format!("{prefix}{}::", m.name);
                    collect_items(items, &next, fns);
                }
            }
            Item::Impl(i) => {
                for f in &i.methods {
                    fns.insert(format!("{prefix}{}", f.name), &f.params);
                }
            }
            _ => {}
        }
    }
}

fn check_fn(f: &FnDecl, fns: &FnModes) -> Result<()> {
    let mut mutable = HashSet::new();
    for p in &f.params {
        if p.mode == ParamMode::MutBorrowed {
            mutable.insert(p.name.clone());
        }
    }
    check_block(&f.body, &mutable, fns)
}

fn check_block(block: &Block, outer: &HashSet<String>, fns: &FnModes) -> Result<()> {
    let mut mutable = outer.clone();
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let(binding) => {
                check_expr(&binding.value, &mutable, fns)?;
                if binding.mutable {
                    mutable.insert(binding.name.clone());
                }
            }
            Stmt::Expr(expr) => check_expr(expr, &mutable, fns)?,
        }
    }
    check_expr(&block.tail, &mutable, fns)
}

fn check_expr(expr: &Expr, mutable: &HashSet<String>, fns: &FnModes) -> Result<()> {
    match expr {
        Expr::Var(..)
        | Expr::Path(..)
        | Expr::Numeral(..)
        | Expr::Str(..)
        | Expr::Bytes(..)
        | Expr::Type(..)
        | Expr::Prop(..)
        | Expr::Refl(..) => Ok(()),
        Expr::FnType(binders, body, _) => {
            for b in binders {
                check_expr(&b.ty, mutable, fns)?;
            }
            check_expr(body, mutable, fns)
        }
        Expr::FnLam(binders, body, _) => {
            let mut inner = mutable.clone();
            for b in binders {
                if let Some(name) = &b.name {
                    inner.remove(name);
                }
            }
            check_expr(body, &inner, fns)
        }
        Expr::App {
            f, implicit, args, ..
        } => {
            check_expr(f, mutable, fns)?;
            for a in implicit {
                check_expr(a, mutable, fns)?;
            }
            if let Some(param_modes) = callee(f).and_then(|n| fns.get(&n)) {
                for (arg, mode) in args.iter().zip(param_modes) {
                    check_arg(arg, *mode, mutable, fns)?;
                }
            }
            for a in args {
                check_expr(a, mutable, fns)?;
            }
            Ok(())
        }
        Expr::Method {
            receiver,
            implicit,
            args,
            ..
        } => {
            check_expr(receiver, mutable, fns)?;
            for a in implicit {
                check_expr(a, mutable, fns)?;
            }
            for a in args {
                check_expr(a, mutable, fns)?;
            }
            Ok(())
        }
        Expr::BinOp { lhs, rhs, .. } => {
            check_expr(lhs, mutable, fns)?;
            check_expr(rhs, mutable, fns)
        }
        Expr::Match(scrut, arms, _) => {
            check_expr(scrut, mutable, fns)?;
            for arm in arms {
                let mut inner = mutable.clone();
                bind_pattern(&arm.pattern, &mut inner);
                check_expr(&arm.body, &inner, fns)?;
            }
            Ok(())
        }
        Expr::Eq(lhs, rhs, _) => {
            check_expr(lhs, mutable, fns)?;
            check_expr(rhs, mutable, fns)
        }
        Expr::Ascribe(inner, ty, _) => {
            check_expr(inner, mutable, fns)?;
            check_expr(ty, mutable, fns)
        }
        Expr::Borrow { inner, .. } => check_expr(inner, mutable, fns),
        Expr::Index { base, index, .. } => {
            check_expr(base, mutable, fns)?;
            check_expr(index, mutable, fns)
        }
        Expr::Assign { place, value, .. } => {
            if !is_mutable_place(place, mutable) {
                return Err(Error::at(
                    place.span(),
                    "cannot assign through an immutable place; bind it with `let mut` or take a `&mut` parameter",
                ));
            }
            check_expr(place, mutable, fns)?;
            check_expr(value, mutable, fns)
        }
        Expr::Block(block) => check_block(block, mutable, fns),
        Expr::Paren(inner, _) => check_expr(inner, mutable, fns),
    }
}

fn bind_pattern(pattern: &Pattern, mutable: &mut HashSet<String>) {
    match pattern {
        Pattern::Wild(_) => {}
        Pattern::Var(name, _) => {
            mutable.remove(name);
        }
        Pattern::Ctor(_, args, _) => {
            for p in args {
                bind_pattern(p, mutable);
            }
        }
    }
}

fn callee(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Var(name, _) => Some(name.clone()),
        Expr::Path(segments, _) => Some(segments.join("::")),
        Expr::Paren(inner, _) => callee(inner),
        _ => None,
    }
}

fn check_arg(arg: &Expr, mode: ParamMode, mutable: &HashSet<String>, fns: &FnModes) -> Result<()> {
    if let Expr::Borrow { span, .. } = arg {
        return Err(Error::at(
            *span,
            "`&`/`&mut` are parameter/return modes; call sites borrow automatically",
        ));
    }
    match mode {
        ParamMode::Owned => check_expr(arg, mutable, fns),
        ParamMode::Borrowed => check_expr(arg, mutable, fns),
        ParamMode::MutBorrowed => {
            if !is_mutable_place(arg, mutable) {
                return Err(Error::at(
                    arg.span(),
                    "this parameter is `inout`; pass a mutable place (`let mut` or a `&mut` parameter)",
                ));
            }
            check_expr(arg, mutable, fns)
        }
    }
}

fn is_mutable_place(expr: &Expr, mutable: &HashSet<String>) -> bool {
    match expr {
        Expr::Var(name, _) => mutable.contains(name),
        Expr::Index { base, .. } => is_mutable_place(base, mutable),
        Expr::Paren(inner, _) => is_mutable_place(inner, mutable),
        _ => false,
    }
}

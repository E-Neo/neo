use std::collections::HashMap;

use crate::check::{self, Access, Ctx, Place};
use crate::conv::{conv, conv_ty};
use crate::core::{
    Branch, PrimLit, PrimOp, PrimTy, RcTm, Tm, abstract_term, app, const_, eq, extern_call, ind,
    io, io_bind, io_pure, lam, pi, pi_with, prim_lit, prim_op, prim_ty, proj, rc, shift, tup,
    tup_ty, var,
};
use crate::env::{
    CtorInfo, EnumInfo, ExternInfo, GlobalDef, Globals, Ownership, Sort, StructField, StructInfo,
};
use crate::eval::{apply_pi, eval, eval_closure, force, vapp, vproj};
use crate::quote::quote;
use crate::resolve::{self, Mode};
use crate::surface::*;
use crate::value::*;
use neo_common::error::{Error, Result, Span};

/// Elaborate and register every declaration in a user program.
pub fn elaborate_program(globals: &mut Globals, program: &Program) -> Result<()> {
    let resolution = resolve::resolve(globals, program, Mode::Program)?;
    let saved = globals.clone();
    resolution.commit(globals);
    match elaborate_resolved(globals, &resolution.program) {
        Ok(()) => Ok(()),
        Err(err) => {
            *globals = saved;
            Err(err)
        }
    }
}

/// Elaborate the prelude and install its auto-import table.
pub fn elaborate_prelude(globals: &mut Globals, program: &Program) -> Result<()> {
    let resolution = resolve::resolve(globals, program, Mode::Prelude)?;
    resolution.commit(globals);
    elaborate_resolved(globals, &resolution.program)
}

fn elaborate_resolved(globals: &mut Globals, program: &Program) -> Result<()> {
    // Enums and aliases come first so every constructor, index, and synonym in
    // a signature is known. The units are already topologically ordered.
    for item in &program.items {
        match item {
            Item::Enum(decl) => elab_enum(globals, decl)?,
            Item::TypeAlias(decl) => elab_type_alias(globals, decl)?,
            _ => {}
        }
    }

    // Register every signature before any body. Method dispatch only needs a
    // callee's type, so this removes any dependence on body order.
    let mut signatures = HashMap::new();
    for item in &program.items {
        match item {
            Item::Extern(decl) => elab_extern(globals, decl)?,
            Item::Fn(decl) => {
                let info = elab_fn_signature(globals, decl)?;
                signatures.insert(fn_global_name(decl), info);
            }
            Item::Enum(_) | Item::TypeAlias(_) => {}
            Item::Mod(_) | Item::Use(_) | Item::Impl(_) | Item::Trait(_) => {
                return Err(Error::at(
                    item_span(item),
                    "internal: unresolved item reached the elaborator",
                ));
            }
        }
    }

    for item in &program.items {
        if let Item::Fn(decl) = item {
            let name = fn_global_name(decl);
            let info = signatures
                .get(&name)
                .ok_or_else(|| Error::new("internal: missing function signature"))?;
            elab_fn_body(globals, decl, &name, info)?;
        }
    }
    crate::recursion::check_program(globals)?;
    Ok(())
}

fn item_span(item: &Item) -> Span {
    match item {
        Item::Mod(decl) => decl.span,
        Item::Use(decl) => decl.span,
        Item::Enum(decl) => decl.span,
        Item::TypeAlias(decl) => decl.span,
        Item::Extern(decl) => decl.span,
        Item::Fn(decl) => decl.span,
        Item::Impl(decl) => decl.span,
        Item::Trait(decl) => decl.span,
    }
}

fn show_sort(sort: Sort) -> String {
    match sort {
        Sort::Prop => "Prop".to_string(),
        Sort::Type(u) => format!("Type {}", u),
    }
}

/// Names reserved by the primitive layer. Redeclaring one would silently change
/// the meaning of existing programs, so declarations are rejected.
fn reserved_name(name: &str) -> Option<String> {
    if PrimTy::from_name(name).is_some() {
        return Some(format!("`{}` is a primitive type", name));
    }
    if PrimOp::from_name(name).is_some() {
        return Some(format!("`{}` is a primitive operation", name));
    }
    if name == "IO" {
        return Some(format!("`{}` is built in", name));
    }
    None
}

fn elab_enum(globals: &mut Globals, decl: &EnumDecl) -> Result<()> {
    let result = elab_enum_inner(globals, decl);
    if result.is_err() {
        globals.enums.remove(&decl.name);
    }
    result
}

/// Elaborate `type Name[params] = Ty` as a transparent kernel definition: its
/// declared type is a telescope of implicit parameters ending in the body's
/// sort, and its body is the corresponding lambda. The kernel unfolds the
/// definition during conversion, so aliases need no elaboration-site rewrite.
fn elab_type_alias(globals: &mut Globals, decl: &TypeAliasDecl) -> Result<()> {
    if globals.enums.contains_key(&decl.name)
        || globals.defs.contains_key(&decl.name)
        || globals.externs.contains_key(&decl.name)
    {
        return Err(Error::at(
            decl.span,
            format!("`{}` is already defined", decl.name),
        ));
    }
    let mut ctx = Ctx::new();
    let mut param_names = Vec::with_capacity(decl.params.len());
    let mut param_tys = Vec::with_capacity(decl.params.len());
    for param in &decl.params {
        let dom = elab_type(globals, &mut ctx, &param.ty)?;
        let value = eval(globals, &ctx.env, &dom);
        param_names.push(param.name.clone());
        param_tys.push(dom);
        ctx.push(param.name.clone(), value);
    }
    let body = elab_type(globals, &mut ctx, &decl.ty)?;
    let sort = check::infer_sort(globals, &mut ctx, &body)?;
    let codomain = match sort {
        Sort::Prop => rc(Tm::Prop),
        Sort::Type(level) => rc(Tm::Type(level)),
    };
    let mut ty = codomain;
    let mut lam_body = body;
    for index in (0..param_names.len()).rev() {
        ty = pi_with(
            param_names[index].clone(),
            param_tys[index].clone(),
            ty,
            true,
        );
        lam_body = lam(
            param_names[index].clone(),
            param_tys[index].clone(),
            lam_body,
        );
    }
    let num_params = param_names.len();
    globals.defs.insert(
        decl.name.clone(),
        GlobalDef::Fn {
            ty,
            body: Some(lam_body),
            num_params,
            num_explicit: 0,
            modes: vec![Ownership::Owned; num_params],
            checked: true,
        },
    );
    Ok(())
}

fn elab_enum_inner(globals: &mut Globals, decl: &EnumDecl) -> Result<()> {
    if globals.enums.contains_key(&decl.name)
        || globals.defs.contains_key(&decl.name)
        || globals.externs.contains_key(&decl.name)
    {
        return Err(Error::at(
            decl.span,
            format!("`{}` is already defined", decl.name),
        ));
    }
    if let Some(message) = reserved_name(&decl.name) {
        return Err(Error::at(decl.span, message));
    }

    let sort = match &decl.sort {
        Some(e) => {
            let mut ctx = Ctx::new();
            let tm = elab_type(globals, &mut ctx, e)?;
            check::infer_sort(globals, &mut Ctx::new(), &tm).map_err(|err| {
                Error::at(e.span(), format!("invalid enum sort: {}", err.message))
            })?;
            let v = force(globals, eval(globals, &ctx.env, &tm));
            match &*v {
                Val::Type(u) => Sort::Type(*u),
                Val::Prop => Sort::Prop,
                _ => {
                    return Err(Error::at(
                        e.span(),
                        "an enum sort must be `Prop` or `Type u`",
                    ));
                }
            }
        }
        None => Sort::Type(0),
    };

    let mut pctx = Ctx::new();
    let mut param_names = Vec::new();
    let mut param_tys = Vec::new();
    for p in &decl.params {
        let tm = elab_type(globals, &mut pctx, &p.ty)?;
        check::infer_sort(globals, &mut pctx, &tm)
            .map_err(|err| Error::at(p.span, format!("invalid enum parameter: {}", err.message)))?;
        let v = eval(globals, &pctx.env, &tm);
        param_names.push(p.name.clone());
        param_tys.push(tm);
        pctx.push(p.name.clone(), v);
    }
    let np = param_names.len();

    // Register the enum before its constructors so that recursive occurrences
    // in field types resolve.
    globals.enums.insert(
        decl.name.clone(),
        EnumInfo {
            name: decl.name.clone(),
            param_names: param_names.clone(),
            param_tys: param_tys.clone(),
            sort,
            ctors: Vec::new(),
            prop_eliminable: false,
        },
    );

    let mut ctor_infos: Vec<CtorInfo> = Vec::new();
    let mut ctor_singleton_ok = Vec::new();
    let mut struct_fields: Option<Vec<StructField>> = None;
    if decl.form != AggregateForm::Enum && decl.ctors.len() != 1 {
        return Err(Error::at(
            decl.span,
            "a struct must declare exactly one constructor",
        ));
    }
    for (idx, c) in decl.ctors.iter().enumerate() {
        let ctor_key = format!("{}::{}", decl.name, c.name);
        if globals.defs.contains_key(&ctor_key)
            || globals.enums.contains_key(&ctor_key)
            || globals.externs.contains_key(&ctor_key)
        {
            return Err(Error::at(
                c.span,
                format!("`{}` is already defined", c.name),
            ));
        }
        if ctor_infos.iter().any(|info| info.name == c.name) {
            return Err(Error::at(
                c.span,
                format!("constructor `{}` is defined twice", c.name),
            ));
        }
        if let Some(message) = reserved_name(&c.name) {
            return Err(Error::at(c.span, message));
        }
        let nf = c.fields.len();
        let mut ctx = Ctx::new();
        for (name, ty) in param_names.iter().zip(param_tys.iter()) {
            let v = eval(globals, &ctx.env, ty);
            ctx.push(name.clone(), v);
        }

        let mut field_names = Vec::new();
        let mut field_tms = Vec::new();
        let mut all_fields_prop = true;
        for (j, f) in c.fields.iter().enumerate() {
            let tm = elab_type(globals, &mut ctx, &f.ty)?;
            crate::positivity::check_field(globals, &decl.name, &tm)?;
            let field_sort = check::infer_sort(globals, &mut ctx, &tm).map_err(|e| {
                Error::at(f.span, format!("invalid constructor field: {}", e.message))
            })?;
            if let Sort::Type(u) = sort
                && field_sort.level() > u
            {
                return Err(Error::at(
                    f.span,
                    format!(
                        "constructor field lives in `{}`, but `{}` is declared in `Type {}`; a field may not be larger than its enum",
                        show_sort(field_sort),
                        decl.name,
                        u
                    ),
                ));
            }
            all_fields_prop &= field_sort == Sort::Prop;
            let v = eval(globals, &ctx.env, &tm);
            let fname = f.name.clone().unwrap_or_else(|| format!("_f{}", j));
            field_names.push(fname.clone());
            field_tms.push(tm);
            ctx.push(fname, v);
        }

        let result_tm = match &c.result {
            Some(e) => elab_type(globals, &mut ctx, e)?,
            None => {
                let args = (0..np).map(|j| var(np + nf - 1 - j)).collect();
                ind(decl.name.clone(), args)
            }
        };

        if c.result.is_some() {
            let result_v = force(globals, eval(globals, &ctx.env, &result_tm));
            let valid = match &*result_v {
                Val::Ind(name, args) => name == &decl.name && args.len() == np,
                _ => false,
            };
            if !valid {
                let shown = crate::pretty::show_val(globals, ctx.level(), &result_v);
                return Err(Error::at(
                    c.span,
                    format!(
                        "constructor `{}` must return `{}`, but returns `{}`",
                        c.name, decl.name, shown
                    ),
                ));
            }
            // Conservative positivity and universe checks for the indices.
            if let Val::Ind(_, args) = &*result_v {
                for arg in args {
                    let tm = quote(globals, ctx.level(), arg);
                    crate::positivity::check_index(globals, &decl.name, &tm)
                        .map_err(|e| Error::at(c.span, e.message))?;
                    let index_sort = check::infer_sort(globals, &mut ctx, &tm).map_err(|e| {
                        Error::at(c.span, format!("invalid constructor index: {}", e.message))
                    })?;
                    if let Sort::Type(u) = sort
                        && index_sort.level() > u
                    {
                        return Err(Error::at(
                            c.span,
                            format!(
                                "constructor index lives in `{}`, but `{}` is declared in `Type {}`; an index may not be larger than its enum",
                                show_sort(index_sort),
                                decl.name,
                                u
                            ),
                        ));
                    }
                }
            }
        }

        let mut ty = result_tm;
        for i in (0..nf).rev() {
            ty = pi(field_names[i].clone(), field_tms[i].clone(), ty);
        }
        for i in (0..np).rev() {
            ty = pi_with(param_names[i].clone(), param_tys[i].clone(), ty, true);
        }

        // Sanity-check that the constructor type is well formed and closed.
        let mut empty = Ctx::new();
        check::infer_sort(globals, &mut empty, &ty).map_err(|e| {
            Error::at(
                c.span,
                format!("invalid constructor `{}`: {}", c.name, e.message),
            )
        })?;

        ctor_infos.push(CtorInfo {
            name: c.name.clone(),
            enum_name: decl.name.clone(),
            index: idx,
            num_params: np,
            num_fields: nf,
            ty,
        });
        if decl.form != AggregateForm::Enum {
            for (j, field) in field_tms.iter().enumerate() {
                if refers_to_binder(field, 0, j) {
                    return Err(Error::at(
                        c.fields[j].span,
                        "struct field types may mention the struct's parameters, but not earlier fields",
                    ));
                }
            }
            struct_fields = Some(
                field_names
                    .iter()
                    .cloned()
                    .zip(field_tms.iter().enumerate())
                    .map(|(name, (index, ty))| StructField {
                        name,
                        // Drop the earlier-field binders so the stored type
                        // lives in the struct's parameter context alone.
                        ty: shift(ty, -(index as isize), 0),
                    })
                    .collect(),
            );
        }
        ctor_singleton_ok.push(all_fields_prop);
    }

    // Singleton elimination: a `Prop` enum can be eliminated into a `Type`
    // only when it has no constructors, or exactly one constructor whose
    // fields are all propositions.
    let prop_eliminable = sort == Sort::Prop
        && (ctor_singleton_ok.is_empty() || (ctor_singleton_ok.len() == 1 && ctor_singleton_ok[0]));
    let enum_info = globals.enums.get_mut(&decl.name).unwrap();
    enum_info.ctors = ctor_infos.clone();
    enum_info.prop_eliminable = prop_eliminable;
    for info in ctor_infos {
        globals.defs.insert(
            format!("{}::{}", decl.name, info.name),
            GlobalDef::Ctor {
                enum_name: info.enum_name.clone(),
                index: info.index,
                ty: info.ty.clone(),
                arity: info.arity(),
            },
        );
    }
    if let Some(fields) = struct_fields {
        globals.structs.insert(
            decl.name.clone(),
            StructInfo {
                ctor: format!("{}::{}", decl.name, decl.ctors[0].name),
                fields,
            },
        );
    }
    Ok(())
}

/// Whether a term refers to one of the `limit` innermost binders of its
/// context, under `depth` additional binders. Used to reject dependent struct
/// fields.
fn refers_to_binder(tm: &RcTm, depth: usize, limit: usize) -> bool {
    let any = |items: &[RcTm]| items.iter().any(|a| refers_to_binder(a, depth, limit));
    match &**tm {
        Tm::Var(i) => *i >= depth && *i - depth < limit,
        Tm::Pi { dom, cod, .. } | Tm::Lam { dom, body: cod, .. } => {
            refers_to_binder(dom, depth, limit) || refers_to_binder(cod, depth + 1, limit)
        }
        Tm::App(f, a) => refers_to_binder(f, depth, limit) || refers_to_binder(a, depth, limit),
        Tm::Eq(a, b, c) => {
            refers_to_binder(a, depth, limit)
                || refers_to_binder(b, depth, limit)
                || refers_to_binder(c, depth, limit)
        }
        Tm::Refl(a) | Tm::Io(a) | Tm::IoPure(a) | Tm::Proj(a, _) => {
            refers_to_binder(a, depth, limit)
        }
        Tm::IoBind { m, k } => {
            refers_to_binder(m, depth, limit) || refers_to_binder(k, depth, limit)
        }
        Tm::Ind(_, args) | Tm::Ctor(_, _, args) | Tm::PrimOp(_, args) | Tm::Extern { args, .. } => {
            any(args)
        }
        Tm::TupTy(items) | Tm::Tup(items) | Tm::VecLit(items) => any(items),
        Tm::Match {
            motive,
            scrut,
            branches,
        } => {
            refers_to_binder(motive, depth, limit)
                || refers_to_binder(scrut, depth, limit)
                || branches
                    .iter()
                    .any(|b| refers_to_binder(&b.body, depth + b.binders, limit))
        }
        Tm::J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            refers_to_binder(ty, depth, limit)
                || refers_to_binder(lhs, depth, limit)
                || refers_to_binder(rhs, depth, limit)
                || refers_to_binder(proof, depth, limit)
                || refers_to_binder(motive, depth, limit)
                || refers_to_binder(refl_case, depth, limit)
        }
        Tm::Type(_) | Tm::Prop | Tm::Const(_) | Tm::PrimTy(_) | Tm::PrimLit(_) => false,
    }
}

struct FnTypeInfo {
    ty: RcTm,
    domains: Vec<(String, RcTm, bool)>,
    ret: RcTm,
}

fn build_fn_type(globals: &Globals, decl: &FnDecl) -> Result<FnTypeInfo> {
    build_sig_type(globals, &decl.params, &decl.ret)
}

fn build_sig_type(globals: &Globals, params: &[Param], ret: &Expr) -> Result<FnTypeInfo> {
    let mut ctx = Ctx::new();
    let mut domains = Vec::new();
    for p in params {
        let tm = elab_type(globals, &mut ctx, &p.ty)?;
        let v = eval(globals, &ctx.env, &tm);
        domains.push((p.name.clone(), tm, p.implicit));
        ctx.push(p.name.clone(), v);
    }
    let ret = elab_type(globals, &mut ctx, ret)?;
    let mut ty = ret.clone();
    for (name, dom, implicit) in domains.iter().rev() {
        ty = pi_with(name.clone(), dom.clone(), ty, *implicit);
    }
    Ok(FnTypeInfo { ty, domains, ret })
}

fn fn_global_name(decl: &FnDecl) -> String {
    match &decl.namespace {
        Some(ns) => format!("{}.{}", ns, decl.name),
        None if decl.module.is_empty() => decl.name.clone(),
        None => format!("{}::{}", decl.module, decl.name),
    }
}

fn surface_type_head(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Var(name, _) => Some(name),
        Expr::App { f, .. } => surface_type_head(f),
        Expr::Paren(e, _) => surface_type_head(e),
        Expr::Borrow { inner, .. } => surface_type_head(inner),
        _ => None,
    }
}

/// Atoms are unrestricted: moving one out of a borrow is a copy, not a move.
fn is_atom_ty(globals: &Globals, ty: &V) -> bool {
    match &*force(globals, ty.clone()) {
        Val::PrimTy(_) | Val::Type(_) | Val::Prop | Val::Pi(..) | Val::Eq(..) | Val::Refl(_) => {
            true
        }
        Val::Ind(name, _) => name == "Bool" || name == "Unit",
        _ => false,
    }
}

/// Whether a value of this type is a linear aggregate: it moves rather than
/// being freely reused, and it has a single owner.
fn is_linear_ty(globals: &Globals, ty: &V) -> bool {
    match &*force(globals, ty.clone()) {
        Val::TupTy(_) => true,
        Val::Ind(name, _) => globals.structs.contains_key(name),
        _ => false,
    }
}

/// Record that `expr` moves the local it denotes, if it is a whole linear
/// local. Aggregate fields are places, not freely movable values.
/// The local that `expr` moves wholesale, if any. Only structs and tuples are
/// linear; field and index places are not movable.
fn moving_local(globals: &Globals, ctx: &Ctx, expr: &Expr) -> Option<usize> {
    let Expr::Var(name, _) = strip_parens(expr) else {
        return None;
    };
    let index = ctx.lookup_index(name)?;
    let ty = ctx.local_ty(index)?.clone();
    let owned = ctx.place(index).is_some_and(|p| p.access == Access::Owned);
    (owned && is_linear_ty(globals, &ty)).then_some(index)
}

fn consume_value(globals: &Globals, ctx: &mut Ctx, expr: &Expr) -> Result<()> {
    if let Some(index) = moving_local(globals, ctx, expr) {
        ctx.mark_moved(index);
        return Ok(());
    }
    let expr = strip_parens(expr);
    if let Expr::Field { .. } | Expr::Index { .. } | Expr::Proj { .. } = expr {
        let Some((place, ty)) = place_expr(globals, ctx, expr) else {
            return Ok(());
        };
        if place.access == Access::Owned && is_linear_ty(globals, &ty) {
            return Err(Error::at(
                expr.span(),
                "cannot move an aggregate out of a place",
            ));
        }
    }
    Ok(())
}

fn strip_parens(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(inner, _) => strip_parens(inner),
        _ => expr,
    }
}

/// Resolve an expression to a place, if it denotes one.
fn place_expr(globals: &Globals, ctx: &Ctx, expr: &Expr) -> Option<(Place, V)> {
    match expr {
        Expr::Var(name, _) => {
            let index = ctx.lookup_index(name)?;
            Some((ctx.place(index)?, ctx.local_ty(index)?.clone()))
        }
        Expr::Paren(inner, _) => place_expr(globals, ctx, inner),
        Expr::Index { base, .. } => {
            let (place, ty) = place_expr(globals, ctx, base)?;
            match &*force(globals, ty) {
                Val::Ind(name, params) if name == "Vec" && params.len() == 1 => {
                    Some((place, params[0].clone()))
                }
                Val::Ind(name, params) if name == "Array" && params.len() == 2 => {
                    Some((place, params[0].clone()))
                }
                _ => None,
            }
        }
        Expr::Field { base, name, .. } => {
            let (place, ty) = place_expr(globals, ctx, base)?;
            let (_, field_ty, _) = struct_field(globals, &ty, Some(name), None)?;
            Some((place, field_ty))
        }
        Expr::Proj { base, index, .. } => {
            let (place, ty) = place_expr(globals, ctx, base)?;
            let (_, field_ty, _) = struct_field(globals, &ty, None, Some(*index))?;
            Some((place, field_ty))
        }
        _ => None,
    }
}

/// The root local of a place expression, used for borrow uniqueness.
fn root_index(ctx: &Ctx, expr: &Expr) -> Option<usize> {
    match expr {
        Expr::Var(name, _) => ctx.lookup_index(name),
        Expr::Paren(inner, _) => root_index(ctx, inner),
        Expr::Index { base, .. } => root_index(ctx, base),
        Expr::Field { base, .. } => root_index(ctx, base),
        Expr::Proj { base, .. } => root_index(ctx, base),
        _ => None,
    }
}

/// Reject moving an aggregate out of a shared or unique borrow.
fn check_owned_use(globals: &Globals, ctx: &Ctx, expr: &Expr) -> Result<()> {
    let Some((place, ty)) = place_expr(globals, ctx, expr) else {
        return Ok(());
    };
    if place.access == Access::Owned || is_atom_ty(globals, &ty) {
        return Ok(());
    }
    Err(Error::at(
        expr.span(),
        "cannot move an aggregate out of a borrow",
    ))
}

/// Matching a struct by value from a shared or unique borrow would let a
/// pattern binder alias a field that can later be mutated in place. Legacy
/// enums are immutable here, so matching a borrowed enum stays allowed.
fn check_struct_borrow_match(globals: &Globals, ctx: &Ctx, scrut: &Expr, ty: &V) -> Result<()> {
    let Val::Ind(name, _) = &*force(globals, ty.clone()) else {
        return Ok(());
    };
    if !globals.structs.contains_key(name) {
        return Ok(());
    }
    if let Some((place, _)) = place_expr(globals, ctx, scrut)
        && place.access != Access::Owned
    {
        return Err(Error::at(
            scrut.span(),
            "cannot match a borrowed struct by value",
        ));
    }
    Ok(())
}

/// Reject a borrow escaping through a function's return position.
fn check_return_expr(globals: &Globals, ctx: &Ctx, expr: &Expr) -> Result<()> {
    match expr {
        Expr::Paren(inner, _) => check_return_expr(globals, ctx, inner),
        Expr::Ascribe(inner, _, _) => check_return_expr(globals, ctx, inner),
        Expr::Match(_, arms, _) => {
            for arm in arms {
                check_return_expr(globals, ctx, &arm.body)?;
            }
            Ok(())
        }
        Expr::Block(block) => check_return_expr(globals, ctx, &block.tail),
        _ => check_owned_use(globals, ctx, expr),
    }
}

fn is_borrow_syntax(expr: &Expr) -> bool {
    match expr {
        Expr::Borrow { .. } => true,
        Expr::Paren(inner, _) => is_borrow_syntax(inner),
        _ => false,
    }
}

/// Check a direct call's arguments against the callee's declared modes.
///
/// Methods reach this through the synthetic application built by
/// `elab_method`, so the receiver is checked as argument zero.
fn check_call_modes(
    globals: &Globals,
    ctx: &mut Ctx,
    name: &str,
    args: &[Expr],
) -> Result<Vec<usize>> {
    // `&`/`&mut` are modes, not expressions. Let elaboration report the
    // dedicated diagnostic instead of a mode mismatch.
    if args.iter().any(is_borrow_syntax) {
        return Ok(Vec::new());
    }
    let (Some(modes), Some(num_explicit)) = (
        globals.get_fn_modes(name),
        globals.get_fn_num_explicit(name),
    ) else {
        return Ok(Vec::new());
    };
    if args.len() != num_explicit {
        return Ok(Vec::new());
    }
    let explicit = &modes[modes.len().saturating_sub(num_explicit)..];
    let mut unique_roots = Vec::new();
    let mut owned = Vec::new();
    for (index, (arg, mode)) in args.iter().zip(explicit).enumerate() {
        match mode {
            Ownership::MutBorrowed => {
                let Some((place, _)) = place_expr(globals, ctx, arg) else {
                    return Err(Error::at(
                        arg.span(),
                        "this parameter is `inout`; pass a mutable place (`let mut` or a `&mut` parameter)",
                    ));
                };
                if !place.mutable {
                    return Err(Error::at(
                        arg.span(),
                        "this parameter is `inout`; pass a mutable place (`let mut` or a `&mut` parameter)",
                    ));
                }
                if let Some(root) = root_index(ctx, arg) {
                    unique_roots.push((root, index));
                }
            }
            Ownership::Owned => {
                check_owned_use(globals, ctx, arg)?;
                owned.push(index);
            }
            Ownership::Borrowed => {}
        }
    }
    for (root, borrowed) in &unique_roots {
        for (index, arg) in args.iter().enumerate() {
            if index == *borrowed {
                continue;
            }
            if root_index(ctx, arg) == Some(*root) {
                return Err(Error::at(
                    arg.span(),
                    "cannot borrow a place mutably more than once in one call",
                ));
            }
        }
    }
    for (index, arg) in args.iter().enumerate() {
        let Some(root) = moving_local(globals, ctx, arg) else {
            continue;
        };
        for (other, other_arg) in args.iter().enumerate() {
            if other != index && root_index(ctx, other_arg) == Some(root) {
                return Err(Error::at(
                    arg.span(),
                    "cannot move a place that another argument also uses in the same call",
                ));
            }
        }
    }
    Ok(owned)
}

fn check_method_decl(globals: &Globals, decl: &FnDecl, name: &str) -> Result<()> {
    let Some(ns) = &decl.namespace else {
        return Ok(());
    };
    let known = PrimTy::from_name(ns).is_some() || globals.get_enum(ns).is_some();
    if !known {
        return Err(Error::at(
            decl.span,
            format!(
                "`{}` is not a type, so `{}` cannot be declared as a method",
                ns, name
            ),
        ));
    }
    let Some(first) = decl.params.iter().find(|p| !p.implicit) else {
        return Err(Error::at(
            decl.span,
            format!("method `{}` needs a receiver parameter", name),
        ));
    };
    match surface_type_head(&first.ty) {
        Some(head) if head.trim_start_matches(resolve::AMBIG_PREFIX) == ns => Ok(()),
        _ => Err(Error::at(
            first.span,
            format!("the first parameter of `{}` must have type `{}`", name, ns),
        )),
    }
}

/// Operators are the only surface spelling of their primitive operations.
/// Using the kernel name directly is an error that names the operator.
fn internal_primitive_error(op: PrimOp, span: Span) -> Option<Error> {
    if !op.is_internal() {
        return None;
    }
    let symbol = op.operator().unwrap_or("");
    Some(Error::at(
        span,
        format!("`{}` is internal; use the `{}` operator", op.name(), symbol),
    ))
}

fn elab_extern(globals: &mut Globals, decl: &ExternDecl) -> Result<()> {
    let name = decl.full_name();
    if !decl.module.is_empty() {
        if PrimTy::from_name(&decl.module).is_some() || globals.get_enum(&decl.module).is_some() {
            return Err(Error::at(
                decl.span,
                format!(
                    "`{}` is a type, so it cannot be a capability namespace",
                    decl.module
                ),
            ));
        }
        if globals.defs.contains_key(&decl.module) {
            return Err(Error::at(
                decl.span,
                format!(
                    "`{}` is already a value; choose another capability namespace",
                    decl.module
                ),
            ));
        }
    }
    if let Some(message) = reserved_name(&decl.name) {
        return Err(Error::at(decl.span, message));
    }
    if globals.defs.contains_key(&name)
        || globals.enums.contains_key(&name)
        || globals.externs.contains_key(&name)
    {
        return Err(Error::at(
            decl.span,
            format!("`{}` is already defined", name),
        ));
    }

    let info = build_sig_type(globals, &decl.params, &decl.ret)?;
    if let Some((param, _, _)) = info.domains.iter().find(|(_, _, implicit)| *implicit) {
        return Err(Error::at(
            decl.span,
            format!("extern parameter `{}` may not be implicit", param),
        ));
    }
    for (param, dom, _) in &info.domains {
        let dom = force(globals, eval(globals, &Vec::new(), dom));
        if !matches!(&*dom, Val::PrimTy(_)) {
            return Err(Error::at(
                decl.span,
                format!(
                    "extern parameter `{}` must have a primitive type (`U32`, `String`, or `Bytes`)",
                    param
                ),
            ));
        }
    }
    let ret = force(globals, eval(globals, &Vec::new(), &info.ret));
    if !matches!(&*ret, Val::Io(_)) {
        return Err(Error::at(decl.span, "an extern must return an `IO` action"));
    }

    let capability = neo_host::lookup(&decl.import).ok_or_else(|| {
        Error::at(
            decl.span,
            format!("unknown host capability `{}`", decl.import),
        )
    })?;
    let declared = force(globals, eval(globals, &Vec::new(), &info.ty));
    let expected = eval(globals, &Vec::new(), &(capability.ty)());
    if !conv(globals, 0, &declared, &expected) {
        let want = crate::pretty::show_val(globals, 0, &expected);
        return Err(Error::at(
            decl.span,
            format!(
                "`{}` must have type `{}` to match capability `{}`",
                name, want, decl.import
            ),
        ));
    }
    globals.add_extern(
        name,
        ExternInfo {
            ty: info.ty,
            import: decl.import.clone(),
        },
    );
    Ok(())
}

fn elab_fn_signature(globals: &mut Globals, decl: &FnDecl) -> Result<FnTypeInfo> {
    let name = fn_global_name(decl);
    check_method_decl(globals, decl, &name)?;
    if globals.defs.contains_key(&name)
        || globals.enums.contains_key(&name)
        || globals.externs.contains_key(&name)
    {
        return Err(Error::at(
            decl.span,
            format!("`{}` is already defined", name),
        ));
    }
    if let Some(message) = reserved_name(&decl.name) {
        return Err(Error::at(decl.span, message));
    }

    let info = build_fn_type(globals, decl)?;
    let num_explicit = info
        .domains
        .iter()
        .filter(|(_, _, implicit)| !implicit)
        .count();
    globals.add_fn_placeholder(&name, info.ty.clone(), info.domains.len(), num_explicit);
    let modes: Vec<Ownership> = decl
        .params
        .iter()
        .map(|p| match p.mode {
            ParamMode::Owned => Ownership::Owned,
            ParamMode::Borrowed => Ownership::Borrowed,
            ParamMode::MutBorrowed => Ownership::MutBorrowed,
        })
        .collect();
    globals.set_fn_modes(&name, modes);
    Ok(info)
}

fn elab_fn_body(globals: &mut Globals, decl: &FnDecl, name: &str, info: &FnTypeInfo) -> Result<()> {
    let mut ctx = Ctx::new();
    for ((pname, dom, _), param) in info.domains.iter().zip(&decl.params) {
        let dom_v = eval(globals, &ctx.env, dom);
        let place = match param.mode {
            ParamMode::Owned => Place::owned(),
            ParamMode::Borrowed => Place::shared(),
            ParamMode::MutBorrowed => Place::unique(),
        };
        ctx.push_place(pname.clone(), dom_v, place);
    }
    let ret_v = eval(globals, &ctx.env, &info.ret);
    let body_expr = Expr::Block(decl.body.clone());
    let mut body = elab_check(globals, &mut ctx, &body_expr, &ret_v)?;
    check_return_expr(globals, &ctx, &decl.body.tail)?;
    for (pname, dom, _) in info.domains.iter().rev() {
        body = lam(pname.clone(), dom.clone(), body);
    }

    let mut type_ctx = Ctx::new();
    check::infer_sort(globals, &mut type_ctx, &info.ty).map_err(|e| {
        Error::at(
            decl.span,
            format!("kernel rejected the type of `{}`: {}", name, e.message),
        )
    })?;
    let ty_v = eval(globals, &Vec::new(), &info.ty);
    let mut body_ctx = Ctx::new();
    check::check(globals, &mut body_ctx, &body, &ty_v).map_err(|e| {
        Error::at(
            decl.span,
            format!("kernel rejected `{}`: {}", name, e.message),
        )
    })?;

    // The authoritative termination check runs on the elaborated core term,
    // while the definition's own body is still opaque.
    crate::recursion::check_def(globals, name, &body).map_err(|e| {
        Error::at(
            decl.span,
            format!("kernel rejected `{}`: {}", name, e.message),
        )
    })?;

    globals.set_fn_body(name, body);
    Ok(())
}

fn elab_type(globals: &Globals, ctx: &mut Ctx, expr: &Expr) -> Result<RcTm> {
    if let Expr::Tup(items, _) = expr {
        let mut tms = Vec::with_capacity(items.len());
        for item in items {
            tms.push(elab_type(globals, ctx, item)?);
        }
        return Ok(tup_ty(tms));
    }
    match expr {
        Expr::Var(name, span) if name.starts_with(resolve::AMBIG_PREFIX) => {
            let chosen = choose_ambiguous_type(globals, name, *span)?;
            return elab_type(globals, ctx, &Expr::Var(chosen, *span));
        }
        Expr::App {
            f,
            implicit,
            args,
            span,
        } => {
            if let Expr::Var(name, name_span) = &**f
                && name.starts_with(resolve::AMBIG_PREFIX)
            {
                let chosen = choose_ambiguous_type(globals, name, *name_span)?;
                let rewritten = Expr::App {
                    f: Box::new(Expr::Var(chosen, *name_span)),
                    implicit: implicit.clone(),
                    args: args.clone(),
                    span: *span,
                };
                return elab_type(globals, ctx, &rewritten);
            }
        }
        _ => {}
    }
    let (tm, ty) = elab_infer(globals, ctx, expr)?;
    check::sort_of_val_in(globals, ctx, &ty)
        .map_err(|e| Error::at(expr.span(), format!("expected a type: {}", e.message)))?;
    Ok(tm)
}

fn choose_ambiguous_type(globals: &Globals, name: &str, span: Span) -> Result<String> {
    let simple = name.trim_start_matches(resolve::AMBIG_PREFIX);
    let mut types: Vec<String> = resolve::ambiguous_candidates(globals, name)
        .into_iter()
        .filter(|key| globals.get_enum(key).is_some())
        .collect();
    types.sort();
    types.dedup();
    match types.len() {
        1 => Ok(types.remove(0)),
        0 => Err(Error::at(span, format!("`{}` is not a type", simple))),
        _ => Err(Error::at(
            span,
            format!(
                "`{}` names more than one type ({}); qualify it",
                simple,
                types.join(" or ")
            ),
        )),
    }
}

pub fn elab_infer(globals: &Globals, ctx: &mut Ctx, expr: &Expr) -> Result<(RcTm, V)> {
    match expr {
        Expr::Var(name, span) => elab_var(globals, ctx, name, *span),
        Expr::Path(segments, span) => Err(Error::at(
            *span,
            format!(
                "internal: unresolved path `{}`; paths are resolved before elaboration",
                segments.join("::")
            ),
        )),
        Expr::Numeral(n, suffix, span) => elab_numeral_infer(*n, *suffix, *span),
        Expr::Float(raw, span) => elab_float(raw, "", *span),
        Expr::Neg(inner, span) => elab_neg_infer(globals, ctx, inner, *span),
        Expr::Str(bytes, _) => Ok((
            prim_lit(PrimLit::Str(std::rc::Rc::from(bytes.as_slice()))),
            vprimty(PrimTy::String),
        )),
        Expr::Bytes(bytes, _) => Ok((
            prim_lit(PrimLit::Bytes(std::rc::Rc::from(bytes.as_slice()))),
            vprimty(PrimTy::Bytes),
        )),
        Expr::Type(u, _) => Ok((rc(Tm::Type(*u)), vtype(u + 1))),
        Expr::Prop(_) => Ok((rc(Tm::Prop), vtype(0))),
        Expr::FnType(binders, body, _) => elab_pi(globals, ctx, binders, body),
        Expr::FnLam(binders, body, span) => elab_lam_infer(globals, ctx, binders, body, *span),
        Expr::App {
            f,
            implicit,
            args,
            span,
        } => {
            if let Expr::Var(n, _) = &**f
                && ctx.lookup_index(n).is_none()
                && globals.is_constructor(n)
            {
                if !implicit.is_empty() {
                    return Err(Error::at(
                        *span,
                        "constructor type arguments are inferred from the expected type; remove the `[...]` arguments",
                    ));
                }
                return elab_ctor_infer(globals, ctx, n, args, *span);
            }
            elab_app(globals, ctx, f, implicit, args, *span)
        }
        Expr::Method { .. } => elab_method(globals, ctx, expr, None),
        Expr::BinOp { op, lhs, rhs, span } => elab_binop_infer(globals, ctx, *op, lhs, rhs, *span),
        Expr::Match(scrut, arms, span) => {
            let (tm, ty) = elab_match(globals, ctx, scrut, arms, None, *span)?;
            Ok((tm, ty))
        }
        Expr::Eq(lhs, rhs, _) => elab_eq(globals, ctx, lhs, rhs),
        Expr::Refl(span) => Err(Error::at(
            *span,
            "`Refl` needs an expected equality type; use it where the type is known",
        )),
        Expr::Ascribe(e, ty, _) => {
            let tm_ty = elab_type(globals, ctx, ty)?;
            let v = eval(globals, &ctx.env, &tm_ty);
            let tm = elab_check(globals, ctx, e, &v)?;
            Ok((tm, v))
        }
        Expr::Block(b) => elab_block_infer(globals, ctx, b),
        Expr::Tup(items, _) => {
            let mut tms = Vec::with_capacity(items.len());
            let mut tys = Vec::with_capacity(items.len());
            for item in items {
                let (tm, ty) = elab_infer(globals, ctx, item)?;
                tms.push(tm);
                tys.push(ty);
            }
            Ok((tup(tms), vtup_ty(tys)))
        }
        Expr::Proj { base, index, span } => {
            let (base_tm, base_ty) = elab_infer(globals, ctx, base)?;
            let base_ty = force(globals, base_ty);
            match &*base_ty {
                Val::TupTy(items) => match items.get(*index) {
                    Some(ty) => Ok((proj(base_tm, *index), ty.clone())),
                    None => Err(Error::at(
                        *span,
                        format!("tuple index `{}` is out of range", index),
                    )),
                },
                Val::Ind(name, _) if globals.structs.contains_key(name) => {
                    field_from_value(globals, ctx, base_tm, base_ty, None, Some(*index), *span)
                }
                _ => {
                    let shown = crate::pretty::show_val(globals, ctx.level(), &base_ty);
                    Err(Error::at(
                        *span,
                        format!("`.{}` expects a tuple, found `{}`", index, shown),
                    ))
                }
            }
        }
        Expr::Field { base, name, span } => elab_field(globals, ctx, base, Some(name), None, *span),
        Expr::Record { name, fields, span } => elab_record(globals, ctx, name, fields, None, *span),
        Expr::Index { base, index, span } => elab_index(globals, ctx, base, index, *span),
        Expr::Assign { place, value, span } => elab_assign(globals, ctx, place, value, *span),
        Expr::Borrow { span, .. } => Err(Error::at(
            *span,
            "`&`/`&mut` are parameter/return modes; call sites borrow automatically",
        )),
        Expr::Paren(e, _) => elab_infer(globals, ctx, e),
    }
}

fn elab_var(globals: &Globals, ctx: &Ctx, name: &str, span: Span) -> Result<(RcTm, V)> {
    if let Some(idx) = ctx.lookup_index(name) {
        if ctx.is_moved(idx) {
            return Err(Error::at(
                span,
                format!("`{}` was moved and cannot be used again", name),
            ));
        }
        let ty = ctx
            .local_ty(idx)
            .cloned()
            .ok_or_else(|| Error::at(span, format!("unbound variable `{}`", name)))?;
        return Ok((var(idx), ty));
    }
    if name == "IO" {
        return Err(Error::at(span, "`IO` expects one parameter in `[]`"));
    }
    if name == "IO::pure" {
        return Err(Error::at(span, "`IO::pure` expects one argument in `()`"));
    }
    if name == "IO::bind" {
        return Err(Error::at(span, "`IO::bind` expects two arguments in `()`"));
    }
    if name.starts_with(resolve::AMBIG_PREFIX) {
        let simple = name.trim_start_matches(resolve::AMBIG_PREFIX);
        let mut candidates = resolve::ambiguous_candidates(globals, name);
        candidates.sort();
        return Err(Error::at(
            span,
            format!(
                "`{}` is ambiguous (could be {}); use it where the expected type is known",
                simple,
                candidates.join(" or ")
            ),
        ));
    }
    if let Some(ty) = PrimTy::from_name(name) {
        return Ok((prim_ty(ty), vtype(0)));
    }
    if let Some(op) = PrimOp::from_name(name) {
        if let Some(err) = internal_primitive_error(op, span) {
            return Err(err);
        }
        return Err(Error::at(
            span,
            format!(
                "primitive `{}` must be fully applied to {} argument(s)",
                op.name(),
                op.domains().len()
            ),
        ));
    }
    if let Some(info) = globals.get_enum(name) {
        if info.param_tys.is_empty() {
            let ty = check::sort_value(info.sort);
            return Ok((ind(name, Vec::new()), ty));
        }
        return Err(Error::at(
            span,
            format!(
                "type constructor `{}` expects {} parameter(s) in `[]`",
                name,
                info.param_tys.len()
            ),
        ));
    }
    if let Some(ty) = globals.get_ty(name) {
        let ty = eval(globals, &Vec::new(), ty);
        return Ok((const_(name), ty));
    }
    if globals.is_extern(name) {
        return Err(Error::at(
            span,
            format!(
                "`{}` is a host capability; call it with `(...)` arguments",
                name
            ),
        ));
    }
    Err(Error::at(span, format!("unknown name `{}`", name)))
}

fn elab_vec_prim(
    globals: &Globals,
    ctx: &mut Ctx,
    op: PrimOp,
    args: &[Expr],
    span: Span,
) -> Result<(RcTm, V)> {
    let expected = match op {
        PrimOp::VecFromList | PrimOp::VecLength | PrimOp::VecLengthNat | PrimOp::ArrayLength => 1,
        PrimOp::VecGet
        | PrimOp::VecPush
        | PrimOp::VecTruncate
        | PrimOp::VecToArray
        | PrimOp::ArrayGet => 2,
        PrimOp::VecSet | PrimOp::ArraySet => 3,
        _ => return Err(Error::at(span, "internal: not a vec primitive")),
    };
    if args.len() != expected {
        return Err(Error::at(
            span,
            format!(
                "primitive `{}` takes {} argument(s), got {}",
                op.name(),
                expected,
                args.len()
            ),
        ));
    }
    let mut tm_args = Vec::with_capacity(args.len());
    for arg in args {
        let (tm, _) = elab_infer(globals, ctx, arg)?;
        tm_args.push(tm);
    }
    let tm = prim_op(op, tm_args);
    let ty = check::infer(globals, ctx, &tm)?;
    Ok((tm, ty))
}

fn elab_enum_app(
    globals: &Globals,
    ctx: &mut Ctx,
    name: &str,
    args: &[Expr],
    span: Span,
) -> Result<(RcTm, V)> {
    let info = globals.get_enum(name).unwrap();
    let param_tys = info.param_tys.clone();
    let sort = info.sort;
    if args.len() != param_tys.len() {
        return Err(Error::at(
            span,
            format!(
                "`{}` expects {} parameter(s) in `[]`, got {}",
                name,
                param_tys.len(),
                args.len()
            ),
        ));
    }
    let mut local_env: Env = Vec::new();
    let mut terms = Vec::new();
    for (arg, pty) in args.iter().zip(param_tys.iter()) {
        let dom = eval(globals, &local_env, pty);
        let tm = elab_check(globals, ctx, arg, &dom)?;
        let v = eval(globals, &ctx.env, &tm);
        local_env.push(v);
        terms.push(tm);
    }
    Ok((ind(name, terms), check::sort_value(sort)))
}

/// `IO[T]`: the opaque action type.
fn elab_io_ty(
    globals: &Globals,
    ctx: &mut Ctx,
    implicit: &[Expr],
    args: &[Expr],
    span: Span,
) -> Result<(RcTm, V)> {
    if !args.is_empty() {
        return Err(Error::at(
            span,
            "`IO` takes its parameter in `[]`, not `()`",
        ));
    }
    let [inner_expr] = implicit else {
        return Err(Error::at(
            span,
            format!("`IO` expects one parameter in `[]`, got {}", implicit.len()),
        ));
    };
    let inner = elab_type(globals, ctx, inner_expr)?;
    let sort = check::infer_sort(globals, ctx, &inner)
        .map_err(|e| Error::at(span, format!("invalid `IO` parameter: {}", e.message)))?;
    match sort {
        Sort::Type(u) => Ok((io(inner), vtype(u))),
        Sort::Prop => Err(Error::at(span, "`IO` expects a type, not a proposition")),
    }
}

fn elab_io_pure(
    globals: &Globals,
    ctx: &mut Ctx,
    implicit: &[Expr],
    args: &[Expr],
    expected: Option<&V>,
    span: Span,
) -> Result<(RcTm, V)> {
    if !implicit.is_empty() {
        return Err(Error::at(span, "`io_pure` takes no implicit arguments"));
    }
    let [value] = args else {
        return Err(Error::at(
            span,
            format!("`io_pure` takes one argument, got {}", args.len()),
        ));
    };
    check_owned_use(globals, ctx, value)?;
    if let Some(expected) = expected {
        let expected = force(globals, expected.clone());
        if let Val::Io(result) = &*expected {
            let value_tm = elab_check(globals, ctx, value, result)?;
            return Ok((io_pure(value_tm), expected.clone()));
        }
    }
    let (value_tm, value_ty) = elab_infer(globals, ctx, value)?;
    Ok((io_pure(value_tm), vio(value_ty)))
}

fn elab_io_bind(
    globals: &Globals,
    ctx: &mut Ctx,
    implicit: &[Expr],
    args: &[Expr],
    expected: Option<&V>,
    span: Span,
) -> Result<(RcTm, V)> {
    if !implicit.is_empty() {
        return Err(Error::at(span, "`io_bind` takes no implicit arguments"));
    }
    let [action, next] = args else {
        return Err(Error::at(
            span,
            format!("`io_bind` takes two arguments, got {}", args.len()),
        ));
    };
    check_owned_use(globals, ctx, action)?;
    let (action_tm, action_ty) = elab_infer(globals, ctx, action)?;
    let action_ty = force(globals, action_ty);
    let produced_ty = match &*action_ty {
        Val::Io(a) => a.clone(),
        _ => {
            return Err(Error::at(
                span,
                "`io_bind`: the first argument is not an `IO` action",
            ));
        }
    };
    // When the result type is known, check the continuation against
    // `(x: A) -> IO[B]`. This lets an unannotated tail such as `io_pure(0)`
    // take its type from the context.
    if let Some(expected) = expected {
        let expected = force(globals, expected.clone());
        if let Val::Io(b) = &*expected {
            let dom = quote(globals, ctx.level(), &produced_ty);
            let cod = shift(&quote(globals, ctx.level(), b), 1, 0);
            let function_ty = eval(globals, &ctx.env, &pi_with("_x", dom, io(cod), false));
            let next_tm = elab_check(globals, ctx, next, &function_ty)?;
            return Ok((io_bind(action_tm, next_tm), expected.clone()));
        }
    }
    let (next_tm, next_ty) = elab_infer(globals, ctx, next)?;
    let next_ty = force(globals, next_ty);
    let (dom, closure) = match &*next_ty {
        Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
        _ => {
            return Err(Error::at(
                span,
                "`io_bind`: the second argument is not a function",
            ));
        }
    };
    if !conv(globals, ctx.level(), &dom, &produced_ty) {
        return Err(Error::at(
            span,
            "`io_bind`: the function does not accept the action's result type",
        ));
    }
    let cod = force(globals, eval_closure(globals, &closure, vvar(ctx.level())));
    let b = match &*cod {
        Val::Io(b) => b.clone(),
        _ => {
            return Err(Error::at(
                span,
                "`io_bind`: the function must return an `IO` action",
            ));
        }
    };
    if check::mentions_level(globals, ctx.level(), &b) {
        return Err(Error::at(
            span,
            "`io_bind`: the result type may not depend on the produced value",
        ));
    }
    Ok((io_bind(action_tm, next_tm), vio(b)))
}

/// Elaborate a saturated capability call such as `stderr.write("x")`.
fn elab_extern_call(
    globals: &Globals,
    ctx: &mut Ctx,
    name: &str,
    implicit: &[Expr],
    args: &[Expr],
    expected: Option<&V>,
    span: Span,
) -> Result<(RcTm, V)> {
    if !implicit.is_empty() {
        return Err(Error::at(span, "an extern takes no implicit arguments"));
    }
    let info = globals
        .get_extern(name)
        .ok_or_else(|| Error::at(span, format!("unknown extern `{}`", name)))?;
    let mut ty = force(globals, eval(globals, &Vec::new(), &info.ty));
    let mut tms = Vec::with_capacity(args.len());
    for arg in args {
        let (dom, closure) = match &*ty {
            Val::Pi(dom, closure, false) => (dom.clone(), closure.clone()),
            Val::Pi(..) => {
                return Err(Error::at(
                    span,
                    format!("extern `{}` takes no implicit arguments", name),
                ));
            }
            _ => {
                return Err(Error::at(
                    span,
                    format!("too many arguments for extern `{}`", name),
                ));
            }
        };
        check_owned_use(globals, ctx, arg)?;
        let tm = elab_check(globals, ctx, arg, &dom)?;
        let v = eval(globals, &ctx.env, &tm);
        ty = force(globals, eval_closure(globals, &closure, v));
        tms.push(tm);
    }
    if let Val::Pi(..) = &*ty {
        return Err(Error::at(
            span,
            format!("too few arguments for extern `{}`", name),
        ));
    }
    let result = match &*ty {
        Val::Io(t) => t.clone(),
        _ => {
            return Err(Error::at(
                span,
                format!("extern `{}` does not return an `IO` action", name),
            ));
        }
    };
    let ty = vio(result);
    if let Some(expected) = expected
        && !conv_ty(globals, ctx.level(), &ty, expected)
    {
        let found = crate::pretty::show_val(globals, ctx.level(), &ty);
        let want = crate::pretty::show_val(globals, ctx.level(), expected);
        return Err(Error::at(
            span,
            format!("type mismatch: expected `{}`, found `{}`", want, found),
        ));
    }
    Ok((extern_call(name.to_string(), tms), ty))
}

fn elab_app(
    globals: &Globals,
    ctx: &mut Ctx,
    f: &Expr,
    implicit: &[Expr],
    args: &[Expr],
    span: Span,
) -> Result<(RcTm, V)> {
    elab_app_with(globals, ctx, f, implicit, args, None, span)
}

/// Elaborate an application whose result is checked against `expected`.
/// The expected type participates in implicit-argument inference.
fn elab_app_check(
    globals: &Globals,
    ctx: &mut Ctx,
    f: &Expr,
    implicit: &[Expr],
    args: &[Expr],
    expected: &V,
    span: Span,
) -> Result<RcTm> {
    let (tm, ty) = elab_app_with(globals, ctx, f, implicit, args, Some(expected), span)?;
    if conv_ty(globals, ctx.level(), &ty, expected) {
        Ok(tm)
    } else {
        let found = crate::pretty::show_val(globals, ctx.level(), &ty);
        let want = crate::pretty::show_val(globals, ctx.level(), expected);
        Err(Error::at(
            span,
            format!("type mismatch: expected `{}`, found `{}`", want, found),
        ))
    }
}

fn elab_app_with(
    globals: &Globals,
    ctx: &mut Ctx,
    f: &Expr,
    implicit: &[Expr],
    args: &[Expr],
    expected: Option<&V>,
    span: Span,
) -> Result<(RcTm, V)> {
    if let Expr::Var(name, _) = f
        && ctx.lookup_index(name).is_none()
    {
        if name.starts_with(resolve::AMBIG_PREFIX)
            && !args.is_empty()
            && let Some(ctor) = choose_app_ctor(globals, name, args.len(), span)?
        {
            return elab_app_with(
                globals,
                ctx,
                &Expr::Var(ctor, f.span()),
                implicit,
                args,
                expected,
                span,
            );
        }
        match name.as_str() {
            "IO" => return elab_io_ty(globals, ctx, implicit, args, span),
            "IO::pure" => return elab_io_pure(globals, ctx, implicit, args, expected, span),
            "IO::bind" => return elab_io_bind(globals, ctx, implicit, args, expected, span),
            _ => {}
        }
        if globals.is_extern(name) {
            return elab_extern_call(globals, ctx, name, implicit, args, expected, span);
        }
    }

    if let Expr::Var(name, _) = f
        && ctx.lookup_index(name).is_none()
        && globals.get_enum(name).is_some()
    {
        if !args.is_empty() {
            return Err(Error::at(
                span,
                format!("the parameters of `{}` are written in `[]`, not `()`", name),
            ));
        }
        return elab_enum_app(globals, ctx, name, implicit, span);
    }

    if let Expr::Var(name, _) = f
        && ctx.lookup_index(name).is_none()
        && let Some(op) = PrimOp::from_name(name)
    {
        if let Some(err) = internal_primitive_error(op, span) {
            return Err(err);
        }
        if !implicit.is_empty() {
            return Err(Error::at(
                span,
                format!("primitive `{}` takes no implicit arguments", op.name()),
            ));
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
            return elab_vec_prim(globals, ctx, op, args, span);
        }
        let domains = op.domains();
        if args.len() != domains.len() {
            let noun = if domains.len() == 1 {
                "argument"
            } else {
                "arguments"
            };
            return Err(Error::at(
                span,
                format!(
                    "primitive `{}` takes {} {}, got {}",
                    op.name(),
                    domains.len(),
                    noun,
                    args.len()
                ),
            ));
        }
        let mut tm_args = Vec::with_capacity(args.len());
        for (arg, dom) in args.iter().zip(domains) {
            tm_args.push(elab_check(globals, ctx, arg, &vprimty(*dom))?);
        }
        let ty = check::prim_result_ty(globals, op)?;
        return Ok((prim_op(op, tm_args), ty));
    }

    let mut owned_args = Vec::new();
    if let Expr::Var(name, _) = f
        && ctx.lookup_index(name).is_none()
    {
        owned_args = check_call_modes(globals, ctx, name, args)?;
    }

    let (mut f_tm, mut f_ty) = elab_infer(globals, ctx, f)?;

    // Apply any explicitly supplied implicit arguments.
    for arg in implicit {
        let ft = force(globals, f_ty);
        let (dom, closure) = match &*ft {
            Val::Pi(dom, closure, true) => (dom.clone(), closure.clone()),
            Val::Pi(_, _, false) => {
                return Err(Error::at(
                    arg.span(),
                    "too many implicit arguments for this function (it has no implicit parameter here)",
                ));
            }
            _ => {
                return Err(Error::at(
                    arg.span(),
                    "too many implicit arguments for this function",
                ));
            }
        };
        let arg_tm = elab_check(globals, ctx, arg, &dom)?;
        let arg_v = eval(globals, &ctx.env, &arg_tm);
        f_tm = app(f_tm, arg_tm);
        f_ty = eval_closure(globals, &closure, arg_v);
    }

    // The remaining leading implicit parameters are inferred.
    let k = leading_implicit_count(globals, ctx.level(), &f_ty);
    let call = ImplicitCall {
        f_tm: &f_tm,
        f_ty: &f_ty,
        args,
        expected,
        span,
    };
    match try_implicit_app(globals, ctx, &call, k) {
        ImplicitResult::Ok(tm, ty) => {
            for index in owned_args {
                consume_value(globals, ctx, &args[index])?;
            }
            Ok((tm, ty))
        }
        ImplicitResult::Failed(err) => Err(err),
        ImplicitResult::NoParams => Err(Error::at(
            span,
            "application: the function has a non-function type",
        )),
    }
}

fn elab_method(
    globals: &Globals,
    ctx: &mut Ctx,
    expr: &Expr,
    expected: Option<&V>,
) -> Result<(RcTm, V)> {
    let Expr::Method {
        receiver,
        name,
        site,
        implicit,
        args,
        span,
    } = expr
    else {
        return Err(Error::new("internal: expected a method call"));
    };
    let span = *span;
    let method = method_global_name(globals, ctx, receiver, name, site, span)?;
    let arity = globals
        .get_fn_num_explicit(&method)
        .ok_or_else(|| Error::at(span, format!("no method `{}` on type", name)))?;
    let supplied = args.len() + 1;
    if supplied != arity {
        let expected_args = arity.saturating_sub(1);
        let noun = if expected_args == 1 {
            "argument"
        } else {
            "arguments"
        };
        return Err(Error::at(
            span,
            format!(
                "method `{}` takes {} {} after the receiver, got {}",
                method,
                expected_args,
                noun,
                args.len()
            ),
        ));
    }
    let f = Expr::Var(method, span);
    let mut call_args = Vec::with_capacity(args.len() + 1);
    call_args.push((**receiver).clone());
    call_args.extend_from_slice(args);
    elab_app_with(globals, ctx, &f, implicit, &call_args, expected, span)
}

fn method_global_name(
    globals: &Globals,
    ctx: &Ctx,
    receiver: &Expr,
    name: &str,
    site: &str,
    span: Span,
) -> Result<String> {
    let mut probe = ctx.clone();
    let (_, ty) = elab_infer(globals, &mut probe, receiver)?;
    let ty = force(globals, ty);
    let head = match &*ty {
        Val::PrimTy(t) => t.name().to_string(),
        Val::Ind(head, _) => head.clone(),
        _ => {
            let shown = crate::pretty::show_val(globals, ctx.level(), &ty);
            return Err(Error::at(
                span,
                format!(
                    "cannot select a method on type `{}`; the receiver type must be concrete",
                    shown
                ),
            ));
        }
    };
    let full = format!("{}.{}", head, name);
    if globals.get_ty(&full).is_none() {
        return Err(Error::at(
            span,
            format!("no method `{}` on type `{}`", name, head),
        ));
    }
    if let Some(vis) = globals.names.visibility.get(&full)
        && !vis.visible_from(site)
    {
        return Err(Error::at(
            span,
            format!("method `{}` on `{}` is private here", name, head),
        ));
    }
    Ok(full)
}

fn leading_implicit_count(globals: &Globals, base: usize, ty: &V) -> usize {
    let mut ty = force(globals, ty.clone());
    let mut count = 0;
    while let Val::Pi(_, closure, true) = &*ty {
        let closure = closure.clone();
        ty = eval_closure(globals, &closure, vvar(base + count));
        count += 1;
    }
    count
}

enum ImplicitResult {
    Ok(RcTm, V),
    NoParams,
    Failed(Error),
}

struct MetaInfo {
    level: usize,
    ty: V,
}

struct ImplicitCall<'a> {
    f_tm: &'a RcTm,
    f_ty: &'a V,
    args: &'a [Expr],
    expected: Option<&'a V>,
    span: Span,
}

fn meta_name(level: usize) -> String {
    // A control character cannot appear in a source identifier, so an
    // internal meta never shadows a user name.
    format!("\u{1}implicit{}", level)
}

/// Insert inferred arguments for the first `k` (implicit) parameters, then
/// elaborate the explicit arguments in the extended context.
fn try_implicit_app(
    globals: &Globals,
    ctx: &Ctx,
    call: &ImplicitCall<'_>,
    k: usize,
) -> ImplicitResult {
    let mut work = ctx.clone();
    let base = work.level();
    let mut ty = call.f_ty.clone();
    let mut metas = Vec::with_capacity(k);
    for _ in 0..k {
        let ft = force(globals, ty);
        let (dom, closure) = match &*ft {
            Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
            _ => return ImplicitResult::NoParams,
        };
        let level = work.level();
        work.push(meta_name(level), dom.clone());
        metas.push(MetaInfo {
            level,
            ty: dom.clone(),
        });
        ty = eval_closure(globals, &closure, vvar(level));
    }
    let levels: Vec<usize> = metas.iter().map(|m| m.level).collect();
    let ext_level = work.level();

    let mut tm = shift(call.f_tm, k as isize, 0);
    for meta in &metas {
        tm = app(tm, var(ext_level - 1 - meta.level));
    }

    let mut sols = std::collections::HashMap::new();
    for arg in call.args {
        let ft = force(globals, ty);
        let (dom, closure) = match &*ft {
            Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
            _ => {
                return ImplicitResult::Failed(Error::at(
                    call.span,
                    "application: the function has a non-function type",
                ));
            }
        };
        let dom = check::apply_solutions(globals, work.level(), &levels, &sols, &dom);
        let arg_tm = {
            let mut meta = MetaSolver {
                levels: &levels,
                sols: &mut sols,
            };
            match elab_arg_with_metas(globals, &mut work, arg, &dom, &mut meta) {
                Ok(tm) => tm,
                Err(err) => return ImplicitResult::Failed(err),
            }
        };
        let arg_v = eval(globals, &work.env, &arg_tm);
        tm = app(tm, arg_tm);
        ty = eval_closure(globals, &closure, arg_v);
    }

    let ty = check::apply_solutions(globals, work.level(), &levels, &sols, &ty);
    if let Some(exp) = call.expected
        && let Err(err) = unify_meta(globals, work.level(), &levels, &mut sols, &ty, exp)
    {
        return ImplicitResult::Failed(err);
    }
    if let Err(err) = resolve_metas(globals, work.level(), &metas, &mut sols) {
        return ImplicitResult::Failed(err);
    }

    let ty = check::apply_solutions(globals, work.level(), &levels, &sols, &ty);
    let tm = strip_metas(globals, base, &metas, &sols, tm);
    let ty_tm = quote(globals, ext_level, &ty);
    let ty_tm = strip_metas(globals, base, &metas, &sols, ty_tm);
    let ty = eval(globals, &ctx.env, &ty_tm);
    if let Some(exp) = call.expected
        && !conv_ty(globals, ctx.level(), &ty, exp)
    {
        let found = crate::pretty::show_val(globals, ctx.level(), &ty);
        let want = crate::pretty::show_val(globals, ctx.level(), exp);
        return ImplicitResult::Failed(Error::at(
            call.span,
            format!("type mismatch: expected `{}`, found `{}`", want, found),
        ));
    }
    ImplicitResult::Ok(tm, ty)
}

fn elab_arg_with_metas(
    globals: &Globals,
    ctx: &mut Ctx,
    arg: &Expr,
    dom: &V,
    meta: &mut MetaSolver<'_>,
) -> Result<RcTm> {
    if let Some((name, args, span)) = ctor_application(arg)
        && ctx.lookup_index(name).is_none()
        && globals.is_constructor(name)
    {
        return elab_ctor_check_metas(globals, ctx, name, args, dom, meta, span);
    }
    if !value_mentions_any(globals, ctx.level(), dom, meta.levels) {
        return elab_check(globals, ctx, arg, dom);
    }
    // An expected type that mentions a metavariable still carries useful
    // information for constructors and lambdas, so try checking first.
    let mut trial = ctx.clone();
    if let Ok(tm) = elab_check(globals, &mut trial, arg, dom) {
        return Ok(tm);
    }
    let (tm, ty) = elab_infer(globals, ctx, arg)?;
    unify_meta(globals, ctx.level(), meta.levels, meta.sols, &ty, dom)?;
    Ok(tm)
}

fn ctor_application(expr: &Expr) -> Option<(&str, &[Expr], Span)> {
    match expr {
        Expr::Var(name, span) => Some((name.as_str(), &[], *span)),
        Expr::App {
            f,
            implicit,
            args,
            span,
        } if implicit.is_empty() => {
            if let Expr::Var(name, _) = &**f {
                Some((name.as_str(), args, *span))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// First-order unification with the fresh implicit arguments as flexible
/// variables. It is deliberately conservative: higher-order meta applications
/// and escaping solutions are rejected.
fn unify_meta(
    globals: &Globals,
    level: usize,
    levels: &[usize],
    sols: &mut std::collections::HashMap<usize, V>,
    a: &V,
    b: &V,
) -> Result<()> {
    let a = force(
        globals,
        check::apply_solutions(globals, level, levels, sols, a),
    );
    let b = force(
        globals,
        check::apply_solutions(globals, level, levels, sols, b),
    );
    if conv(globals, level, &a, &b) {
        return Ok(());
    }
    if let Some(var) = as_meta(&a, levels) {
        return bind_meta(globals, level, levels, sols, var, &b);
    }
    if let Some(var) = as_meta(&b, levels) {
        return bind_meta(globals, level, levels, sols, var, &a);
    }

    match (&*a, &*b) {
        (Val::Pi(da, ca, _), Val::Pi(db, cb, _)) => {
            unify_meta(globals, level, levels, sols, da, db)?;
            let fresh = vvar(level);
            let ca = eval_closure(globals, ca, fresh.clone());
            let cb = eval_closure(globals, cb, fresh);
            unify_meta(globals, level + 1, levels, sols, &ca, &cb)
        }
        (Val::Ind(n1, a1), Val::Ind(n2, a2)) if n1 == n2 => {
            unify_meta_lists(globals, level, levels, sols, a1, a2)
        }
        (Val::Ctor(n1, i1, a1), Val::Ctor(n2, i2, a2)) if n1 == n2 && i1 == i2 => {
            unify_meta_lists(globals, level, levels, sols, a1, a2)
        }
        (Val::Eq(t1, l1, r1), Val::Eq(t2, l2, r2)) => {
            unify_meta(globals, level, levels, sols, t1, t2)?;
            unify_meta(globals, level, levels, sols, l1, l2)?;
            unify_meta(globals, level, levels, sols, r1, r2)
        }
        (Val::Refl(x), Val::Refl(y)) => unify_meta(globals, level, levels, sols, x, y),
        (Val::Io(x), Val::Io(y)) => unify_meta(globals, level, levels, sols, x, y),
        (Val::Neutral(n1), Val::Neutral(n2)) => match (&**n1, &**n2) {
            (Neutral::App(f1, a1), Neutral::App(f2, a2)) => {
                unify_meta(
                    globals,
                    level,
                    levels,
                    sols,
                    &vneutral((**f1).clone()),
                    &vneutral((**f2).clone()),
                )?;
                unify_meta(globals, level, levels, sols, a1, a2)
            }
            (Neutral::Global(x), Neutral::Global(y)) if x == y => Ok(()),
            _ => Err(unify_failure(globals, level, &a, &b)),
        },
        (Val::Type(u), Val::Type(v)) if u == v => Ok(()),
        (Val::Prop, Val::Prop) => Ok(()),
        _ => Err(unify_failure(globals, level, &a, &b)),
    }
}

fn unify_meta_lists(
    globals: &Globals,
    level: usize,
    levels: &[usize],
    sols: &mut std::collections::HashMap<usize, V>,
    a: &[V],
    b: &[V],
) -> Result<()> {
    if a.len() != b.len() {
        return Err(Error::new(
            "cannot infer implicit arguments: length mismatch",
        ));
    }
    for (x, y) in a.iter().zip(b.iter()) {
        unify_meta(globals, level, levels, sols, x, y)?;
    }
    Ok(())
}

fn as_meta(value: &V, levels: &[usize]) -> Option<usize> {
    if let Val::Neutral(n) = &**value
        && let Neutral::Var(level) = &**n
        && levels.contains(level)
    {
        Some(*level)
    } else {
        None
    }
}

fn bind_meta(
    globals: &Globals,
    level: usize,
    levels: &[usize],
    sols: &mut std::collections::HashMap<usize, V>,
    var: usize,
    value: &V,
) -> Result<()> {
    if let Some(existing) = sols.get(&var).cloned() {
        return unify_meta(globals, level, levels, sols, &existing, value);
    }
    let free = free_var_levels(globals, level, value);
    if free.contains(&var) {
        return Err(Error::new(
            "cannot infer implicit argument: cyclic index solution",
        ));
    }
    for other in &free {
        if *other >= var && !levels.contains(other) {
            return Err(Error::new(
                "cannot infer implicit argument: solution would escape its scope",
            ));
        }
    }
    sols.insert(var, value.clone());
    Ok(())
}

fn resolve_metas(
    globals: &Globals,
    level: usize,
    metas: &[MetaInfo],
    sols: &mut std::collections::HashMap<usize, V>,
) -> Result<()> {
    let levels: Vec<usize> = metas.iter().map(|m| m.level).collect();
    for _ in 0..=levels.len() {
        for meta in metas {
            if let Some(solution) = sols.get(&meta.level).cloned() {
                let solution = check::apply_solutions(globals, level, &levels, sols, &solution);
                sols.insert(meta.level, solution);
            }
        }
    }
    for meta in metas {
        let Some(solution) = sols.get(&meta.level) else {
            let ty = crate::pretty::show_val(globals, level, &meta.ty);
            return Err(Error::new(format!(
                "cannot infer implicit argument of type `{}`; pass it explicitly with `[...]`",
                ty
            )));
        };
        let free = free_var_levels(globals, level, solution);
        if free.iter().any(|l| levels.contains(l)) {
            return Err(Error::new(
                "cannot infer implicit arguments: cyclic solutions",
            ));
        }
    }
    Ok(())
}

/// Remove the fresh implicit-argument variables from a term, substituting their
/// solved values. The metas are the innermost locals, in order.
fn strip_metas(
    globals: &Globals,
    base: usize,
    metas: &[MetaInfo],
    sols: &std::collections::HashMap<usize, V>,
    mut tm: RcTm,
) -> RcTm {
    for (i, meta) in metas.iter().enumerate().rev() {
        let solution = sols
            .get(&meta.level)
            .expect("internal: unresolved implicit argument");
        let replacement = quote(globals, base + i, solution);
        tm = instantiate(&tm, &replacement);
    }
    tm
}

fn value_mentions_any(globals: &Globals, level: usize, value: &V, levels: &[usize]) -> bool {
    free_var_levels(globals, level, value)
        .iter()
        .any(|l| levels.contains(l))
}

fn free_var_levels(globals: &Globals, level: usize, value: &V) -> Vec<usize> {
    let tm = quote(globals, level, value);
    let mut out = Vec::new();
    collect_free_levels(&tm, level, 0, &mut out);
    out.sort_unstable();
    out.dedup();
    out
}

fn collect_free_levels(tm: &RcTm, level: usize, depth: usize, out: &mut Vec<usize>) {
    match &**tm {
        Tm::Var(i) if *i >= depth => {
            out.push(level + depth - 1 - *i);
        }
        Tm::Var(_) | Tm::Const(_) | Tm::Type(_) | Tm::Prop | Tm::PrimTy(_) | Tm::PrimLit(_) => {}
        Tm::VecLit(items) => {
            for item in items {
                collect_free_levels(item, level, depth, out);
            }
        }
        Tm::TupTy(items) | Tm::Tup(items) => {
            for item in items {
                collect_free_levels(item, level, depth, out);
            }
        }
        Tm::Proj(scrut, _) => collect_free_levels(scrut, level, depth, out),
        Tm::PrimOp(_, args) => {
            for arg in args {
                collect_free_levels(arg, level, depth, out);
            }
        }
        Tm::Io(t) | Tm::IoPure(t) => collect_free_levels(t, level, depth, out),
        Tm::IoBind { m, k } => {
            collect_free_levels(m, level, depth, out);
            collect_free_levels(k, level, depth, out);
        }
        Tm::Extern { args, .. } => {
            for arg in args {
                collect_free_levels(arg, level, depth, out);
            }
        }
        Tm::Pi { dom, cod, .. } | Tm::Lam { dom, body: cod, .. } => {
            collect_free_levels(dom, level, depth, out);
            collect_free_levels(cod, level, depth + 1, out);
        }
        Tm::App(f, a) => {
            collect_free_levels(f, level, depth, out);
            collect_free_levels(a, level, depth, out);
        }
        Tm::Ind(_, args) | Tm::Ctor(_, _, args) => {
            for arg in args {
                collect_free_levels(arg, level, depth, out);
            }
        }
        Tm::Match {
            motive,
            scrut,
            branches,
        } => {
            collect_free_levels(motive, level, depth, out);
            collect_free_levels(scrut, level, depth, out);
            for branch in branches {
                collect_free_levels(&branch.body, level, depth + branch.binders, out);
            }
        }
        Tm::Eq(a, b, c) => {
            collect_free_levels(a, level, depth, out);
            collect_free_levels(b, level, depth, out);
            collect_free_levels(c, level, depth, out);
        }
        Tm::Refl(a) => collect_free_levels(a, level, depth, out),
        Tm::J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            collect_free_levels(ty, level, depth, out);
            collect_free_levels(lhs, level, depth, out);
            collect_free_levels(rhs, level, depth, out);
            collect_free_levels(proof, level, depth, out);
            collect_free_levels(motive, level, depth, out);
            collect_free_levels(refl_case, level, depth, out);
        }
    }
}

fn unify_failure(globals: &Globals, level: usize, a: &V, b: &V) -> Error {
    let a = crate::pretty::show_val(globals, level, a);
    let b = crate::pretty::show_val(globals, level, b);
    Error::new(format!(
        "cannot infer implicit arguments: `{}` and `{}` are not equal",
        a, b
    ))
}

fn elab_pi(globals: &Globals, ctx: &mut Ctx, binders: &[Binder], body: &Expr) -> Result<(RcTm, V)> {
    let mut doms = Vec::new();
    for b in binders {
        let tm = elab_type(globals, ctx, &b.ty)?;
        let v = eval(globals, &ctx.env, &tm);
        let name = b
            .name
            .clone()
            .unwrap_or_else(|| format!("_x{}", doms.len()));
        ctx.push(name.clone(), v);
        doms.push((name, tm, b.implicit));
    }
    let cod = elab_type(globals, ctx, body)?;
    for _ in 0..doms.len() {
        ctx.pop();
    }
    let mut tm = cod;
    for (name, dom, implicit) in doms.into_iter().rev() {
        tm = pi_with(name, dom, tm, implicit);
    }
    let ty = check::infer(globals, ctx, &tm)?;
    Ok((tm, ty))
}

fn elab_lam_infer(
    globals: &Globals,
    ctx: &mut Ctx,
    binders: &[Binder],
    body: &Expr,
    span: Span,
) -> Result<(RcTm, V)> {
    let mut doms = Vec::new();
    for b in binders {
        let tm = elab_type(globals, ctx, &b.ty)?;
        let v = eval(globals, &ctx.env, &tm);
        let name = b
            .name
            .clone()
            .unwrap_or_else(|| format!("_x{}", doms.len()));
        ctx.push(name.clone(), v);
        doms.push((name, tm, b.implicit));
    }
    if doms.is_empty() {
        return Err(Error::at(span, "a lambda must bind at least one argument"));
    }
    let (body_tm, body_ty) = elab_infer(globals, ctx, body)?;
    let cod = quote(globals, ctx.level(), &body_ty);
    for _ in 0..doms.len() {
        ctx.pop();
    }
    let mut tm = body_tm;
    let mut ty_tm = cod;
    for (name, dom, implicit) in doms.into_iter().rev() {
        tm = lam(name.clone(), dom.clone(), tm);
        ty_tm = pi_with(name, dom, ty_tm, implicit);
    }
    let ty = eval(globals, &ctx.env, &ty_tm);
    Ok((tm, ty))
}

fn elab_eq(globals: &Globals, ctx: &mut Ctx, lhs: &Expr, rhs: &Expr) -> Result<(RcTm, V)> {
    let (lhs_tm, lhs_ty) = elab_infer(globals, ctx, lhs)?;
    let rhs_tm = elab_check(globals, ctx, rhs, &lhs_ty)?;
    let ty_tm = quote(globals, ctx.level(), &lhs_ty);
    Ok((eq(ty_tm, lhs_tm, rhs_tm), vprop()))
}

/// `base[index]` reads an element. It is a projection, not a copy: the
/// interpreter shares the element and codegen will produce a borrow.
/// Resolve a struct field by name or position, returning its index, type, and
/// the struct (enum) name.
fn struct_field(
    globals: &Globals,
    ty: &V,
    name: Option<&str>,
    index: Option<usize>,
) -> Option<(usize, V, String)> {
    let ty = force(globals, ty.clone());
    let Val::Ind(enum_name, params) = &*ty else {
        return None;
    };
    let info = globals.structs.get(enum_name)?;
    let field_index = match (name, index) {
        (Some(name), _) => info.fields.iter().position(|f| f.name == name)?,
        (None, Some(index)) => index,
        (None, None) => return None,
    };
    let field = info.fields.get(field_index)?;
    Some((
        field_index,
        eval(globals, params, &field.ty),
        enum_name.clone(),
    ))
}

/// `base.field`: read a field of a struct by lowering it to a one-constructor
/// match. The interpreter and codegen then see only the ordinary enum.
fn elab_field(
    globals: &Globals,
    ctx: &mut Ctx,
    base: &Expr,
    name: Option<&str>,
    index: Option<usize>,
    span: Span,
) -> Result<(RcTm, V)> {
    let (base_tm, base_ty) = elab_infer(globals, ctx, base)?;
    field_from_value(globals, ctx, base_tm, base_ty, name, index, span)
}

fn field_from_value(
    globals: &Globals,
    ctx: &Ctx,
    base_tm: RcTm,
    base_ty: V,
    name: Option<&str>,
    index: Option<usize>,
    span: Span,
) -> Result<(RcTm, V)> {
    let (field_index, field_ty, enum_name) = struct_field(globals, &base_ty, name, index)
        .ok_or_else(|| {
            let shown =
                crate::pretty::show_val(globals, ctx.level(), &force(globals, base_ty.clone()));
            let message = match name {
                Some(n) => format!("`{}` has no field `{}`", shown, n),
                None => format!("`{}` has no field at index `{}`", shown, index.unwrap_or(0)),
            };
            Error::at(span, message)
        })?;
    let ctor = globals
        .get_enum(&enum_name)
        .and_then(|e| e.ctors.first())
        .ok_or_else(|| Error::new(format!("`{}` has no constructor", enum_name)))?;
    let dom = quote(globals, ctx.level(), &base_ty);
    let cod = quote(globals, ctx.level() + 1, &field_ty);
    let motive = lam("_", dom, cod);
    let body = var(ctor.num_fields - 1 - field_index);
    let tm = rc(Tm::Match {
        motive,
        scrut: base_tm,
        branches: vec![Branch {
            ctor: ctor.name.clone(),
            binders: ctor.num_fields,
            body,
            impossible: false,
        }],
    });
    Ok((tm, field_ty))
}

fn elab_record(
    globals: &Globals,
    ctx: &mut Ctx,
    name: &str,
    fields: &[(String, Expr)],
    expected: Option<&V>,
    span: Span,
) -> Result<(RcTm, V)> {
    let info = globals.structs.get(name).cloned().ok_or_else(|| {
        Error::at(
            span,
            format!(
                "`{}` is not a struct; record literals need a struct type",
                name
            ),
        )
    })?;
    let mut ordered: Vec<Option<Expr>> = vec![None; info.fields.len()];
    for (field_name, value) in fields {
        let index = info
            .fields
            .iter()
            .position(|f| f.name == *field_name)
            .ok_or_else(|| {
                Error::at(
                    value.span(),
                    format!("`{}` has no field `{}`", name, field_name),
                )
            })?;
        if ordered[index].replace(value.clone()).is_some() {
            return Err(Error::at(
                value.span(),
                format!("field `{}` is given twice", field_name),
            ));
        }
    }
    let mut args = Vec::with_capacity(info.fields.len());
    for (index, field) in ordered.into_iter().enumerate() {
        match field {
            Some(value) => args.push(value),
            None => {
                return Err(Error::at(
                    span,
                    format!("missing field `{}` in `{}`", info.fields[index].name, name),
                ));
            }
        }
    }
    match expected {
        Some(expected) => {
            let tm = elab_ctor_check(globals, ctx, &info.ctor, &args, expected, span)?;
            Ok((tm, expected.clone()))
        }
        None => elab_ctor_infer(globals, ctx, &info.ctor, &args, span),
    }
}

fn elab_index(
    globals: &Globals,
    ctx: &mut Ctx,
    base: &Expr,
    index: &Expr,
    span: Span,
) -> Result<(RcTm, V)> {
    let (base_tm, base_ty) = elab_infer(globals, ctx, base)?;
    let base_ty = force(globals, base_ty);
    let op = match &*base_ty {
        Val::Ind(name, params) if name == "Vec" && params.len() == 1 => PrimOp::VecGet,
        Val::Ind(name, params) if name == "Array" && params.len() == 2 => PrimOp::ArrayGet,
        _ => {
            let shown = crate::pretty::show_val(globals, ctx.level(), &base_ty);
            return Err(Error::at(
                span,
                format!("`[]` indexes a vec or array, found `{}`", shown),
            ));
        }
    };
    let index_tm = elab_check(globals, ctx, index, &vprimty(PrimTy::U32))?;
    let tm = prim_op(op, vec![base_tm, index_tm]);
    let ty = check::infer(globals, ctx, &tm)?;
    Ok((tm, ty))
}

/// `place = value`, where `place` is a vec/array projection or a struct field.
fn elab_assign(
    globals: &Globals,
    ctx: &mut Ctx,
    place: &Expr,
    value: &Expr,
    span: Span,
) -> Result<(RcTm, V)> {
    match place {
        Expr::Index { base, index, .. } => {
            elab_assign_index(globals, ctx, base, index, value, span)
        }
        Expr::Field { base, name, .. } => elab_assign_field(globals, ctx, base, name, value, span),
        Expr::Proj { base, index, .. } => elab_assign_proj(globals, ctx, base, *index, value, span),
        Expr::Paren(inner, _) => elab_assign(globals, ctx, inner, value, span),
        _ => Err(Error::at(
            span,
            "the left-hand side of `=` must be a mutable place such as `a[i]` or `p.field`",
        )),
    }
}

fn check_mutable_place(globals: &Globals, ctx: &Ctx, base: &Expr) -> Result<()> {
    if let Some((place, _)) = place_expr(globals, ctx, base)
        && !place.mutable
    {
        return Err(Error::at(
            base.span(),
            "cannot assign through an immutable place; bind it with `let mut` or take a `&mut` parameter",
        ));
    }
    Ok(())
}

fn elab_assign_index(
    globals: &Globals,
    ctx: &mut Ctx,
    base: &Expr,
    index: &Expr,
    value: &Expr,
    span: Span,
) -> Result<(RcTm, V)> {
    check_mutable_place(globals, ctx, base)?;
    check_owned_use(globals, ctx, value)?;
    let (base_tm, base_ty) = elab_infer(globals, ctx, base)?;
    let base_ty = force(globals, base_ty);
    let (op, element) = match &*base_ty {
        Val::Ind(name, params) if name == "Vec" && params.len() == 1 => {
            (PrimOp::VecSet, params[0].clone())
        }
        Val::Ind(name, params) if name == "Array" && params.len() == 2 => {
            (PrimOp::ArraySet, params[0].clone())
        }
        _ => {
            let shown = crate::pretty::show_val(globals, ctx.level(), &base_ty);
            return Err(Error::at(
                span,
                format!("`[]` indexes a vec or array, found `{}`", shown),
            ));
        }
    };
    let index_tm = elab_check(globals, ctx, index, &vprimty(PrimTy::U32))?;
    let value_tm = elab_check(globals, ctx, value, &element)?;
    consume_value(globals, ctx, value)?;
    let tm = prim_op(op, vec![base_tm, index_tm, value_tm]);
    Ok((tm, vind("Unit", Vec::new())))
}

fn elab_assign_field(
    globals: &Globals,
    ctx: &mut Ctx,
    base: &Expr,
    name: &str,
    value: &Expr,
    span: Span,
) -> Result<(RcTm, V)> {
    check_mutable_place(globals, ctx, base)?;
    check_owned_use(globals, ctx, value)?;
    let (base_tm, base_ty) = elab_infer(globals, ctx, base)?;
    let (field_index, field_ty, _) =
        struct_field(globals, &base_ty, Some(name), None).ok_or_else(|| {
            let shown =
                crate::pretty::show_val(globals, ctx.level(), &force(globals, base_ty.clone()));
            Error::at(span, format!("no field `{}` on type `{}`", name, shown))
        })?;
    let index_tm = prim_lit(PrimLit::U32(field_index as u32));
    let value_tm = elab_check(globals, ctx, value, &field_ty)?;
    consume_value(globals, ctx, value)?;
    let tm = prim_op(PrimOp::FieldSet, vec![base_tm, index_tm, value_tm]);
    Ok((tm, vind("Unit", Vec::new())))
}

fn elab_assign_proj(
    globals: &Globals,
    ctx: &mut Ctx,
    base: &Expr,
    index: usize,
    value: &Expr,
    span: Span,
) -> Result<(RcTm, V)> {
    check_mutable_place(globals, ctx, base)?;
    check_owned_use(globals, ctx, value)?;
    let (base_tm, base_ty) = elab_infer(globals, ctx, base)?;
    let (field_index, field_ty, _) = struct_field(globals, &base_ty, None, Some(index))
        .ok_or_else(|| {
            let shown =
                crate::pretty::show_val(globals, ctx.level(), &force(globals, base_ty.clone()));
            Error::at(
                span,
                format!(
                    "`.{}` is not an assignable struct field on `{}`",
                    index, shown
                ),
            )
        })?;
    let index_tm = prim_lit(PrimLit::U32(field_index as u32));
    let value_tm = elab_check(globals, ctx, value, &field_ty)?;
    consume_value(globals, ctx, value)?;
    let tm = prim_op(PrimOp::FieldSet, vec![base_tm, index_tm, value_tm]);
    Ok((tm, vind("Unit", Vec::new())))
}

fn elab_block_infer(globals: &Globals, ctx: &mut Ctx, block: &Block) -> Result<(RcTm, V)> {
    let saved = elab_bindings(globals, ctx, block)?;
    let (tail_tm, tail_ty) = elab_infer(globals, ctx, &block.tail)?;
    // Compute the result type before popping the bindings. Kernel inference of
    // the let-chain would lose the implicit-parameter metadata of a function
    // value, so substitute through the binding types instead.
    let ty = type_after_bindings(globals, ctx, &saved, &tail_ty)?;
    for _ in &block.stmts {
        ctx.pop();
    }
    let mut tm = tail_tm;
    for (name, dom, value) in saved.into_iter().rev() {
        tm = app(lam(name, dom, tm), value);
    }
    Ok((tm, ty))
}

/// Result type of a nested chain of let-bindings `((fn(x: A) => tail) value)`.
///
/// `saved` is in binding order: each domain and value lives in the context
/// prefix that precedes its binding, and `tail_ty` lives in the fully extended
/// context. `ctx` must still contain every binding.
fn type_after_bindings(
    globals: &Globals,
    ctx: &Ctx,
    saved: &[(String, RcTm, RcTm)],
    tail_ty: &V,
) -> Result<V> {
    let base = ctx.level() - saved.len();
    let mut ty = tail_ty.clone();
    for i in (0..saved.len()).rev() {
        let (name, dom, value) = &saved[i];
        let cod = quote(globals, base + i + 1, &ty);
        let pi_tm = pi_with(name.clone(), dom.clone(), cod, false);
        let here = ctx.env[..base + i + 1].to_vec();
        let pi_v = eval(globals, &here, &pi_tm);
        let prefix = ctx.env[..base + i].to_vec();
        let value_v = eval(globals, &prefix, value);
        ty = apply_pi(globals, pi_v, value_v)
            .ok_or_else(|| Error::new("internal: binding type is not a function"))?;
    }
    Ok(ty)
}

fn elab_block_check(globals: &Globals, ctx: &mut Ctx, block: &Block, expected: &V) -> Result<RcTm> {
    let saved = elab_bindings(globals, ctx, block)?;
    let tail_tm = elab_check(globals, ctx, &block.tail, expected)?;
    for _ in &block.stmts {
        ctx.pop();
    }
    let mut tm = tail_tm;
    for (name, dom, value) in saved.into_iter().rev() {
        tm = app(lam(name, dom, tm), value);
    }
    Ok(tm)
}

fn elab_bindings(
    globals: &Globals,
    ctx: &mut Ctx,
    block: &Block,
) -> Result<Vec<(String, RcTm, RcTm)>> {
    let mut saved = Vec::new();
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let(b) => {
                check_owned_use(globals, ctx, &b.value)?;
                let (value_tm, value_ty, dom) = match &b.ty {
                    Some(ty_expr) => {
                        let dom = elab_type(globals, ctx, ty_expr)?;
                        let value_ty = eval(globals, &ctx.env, &dom);
                        let value_tm = elab_check(globals, ctx, &b.value, &value_ty)?;
                        (value_tm, value_ty, dom)
                    }
                    None => {
                        let (value_tm, value_ty) = elab_infer(globals, ctx, &b.value)?;
                        let dom = quote(globals, ctx.level(), &value_ty);
                        (value_tm, value_ty, dom)
                    }
                };
                consume_value(globals, ctx, &b.value)?;
                saved.push((b.name.clone(), dom, value_tm));
                let place = if b.mutable {
                    Place::owned_mut()
                } else {
                    Place::owned()
                };
                ctx.push_place(b.name.clone(), value_ty, place);
            }
            Stmt::Expr(e) => {
                let (value_tm, value_ty) = elab_infer(globals, ctx, e)?;
                let unit = vind("Unit", Vec::new());
                if !conv_ty(globals, ctx.level(), &value_ty, &unit) {
                    let found = crate::pretty::show_val(globals, ctx.level(), &value_ty);
                    return Err(Error::at(
                        e.span(),
                        format!(
                            "a statement expression must have type `Unit`, found `{}`",
                            found
                        ),
                    ));
                }
                let dom = ind("Unit", Vec::new());
                saved.push(("_".to_string(), dom, value_tm));
                ctx.push("_".to_string(), unit);
            }
        }
    }
    Ok(saved)
}

pub fn elab_check(globals: &Globals, ctx: &mut Ctx, expr: &Expr, expected: &V) -> Result<RcTm> {
    match expr {
        Expr::FnLam(binders, body, span) => {
            elab_lam_check(globals, ctx, binders, body, expected, *span)
        }
        Expr::Numeral(n, suffix, span) => {
            elab_numeral_check(globals, ctx, *n, *suffix, *span, expected)
        }
        Expr::Float(raw, span) => elab_float_check(globals, ctx, raw, *span, expected),
        Expr::Neg(inner, span) => elab_neg_check(globals, ctx, inner, *span, expected),
        Expr::Refl(span) => elab_refl(globals, ctx, expected, *span),
        Expr::Var(n, span) => {
            if ctx.lookup_index(n).is_none() && n.starts_with(resolve::AMBIG_PREFIX) {
                let chosen = choose_ambiguous_name(globals, n, expected, *span)?;
                return elab_check(globals, ctx, &Expr::Var(chosen, *span), expected);
            }
            if ctx.lookup_index(n).is_none() && globals.is_constructor(n) {
                elab_ctor_check(globals, ctx, n, &[], expected, *span)
            } else {
                infer_and_check(globals, ctx, expr, expected)
            }
        }
        Expr::App {
            f,
            implicit,
            args,
            span,
        } => {
            if let Expr::Var(n, _) = &**f
                && ctx.lookup_index(n).is_none()
                && n.starts_with(resolve::AMBIG_PREFIX)
            {
                let chosen = choose_ambiguous_name(globals, n, expected, *span)?;
                let f = Expr::Var(chosen, f.span());
                return elab_check(
                    globals,
                    ctx,
                    &Expr::App {
                        f: Box::new(f),
                        implicit: implicit.clone(),
                        args: args.clone(),
                        span: *span,
                    },
                    expected,
                );
            }
            if let Expr::Var(n, _) = &**f
                && ctx.lookup_index(n).is_none()
                && globals.is_constructor(n)
            {
                if !implicit.is_empty() {
                    return Err(Error::at(
                        *span,
                        "constructor type arguments are inferred from the expected type; remove the `[...]` arguments",
                    ));
                }
                return elab_ctor_check(globals, ctx, n, args, expected, *span);
            }
            elab_app_check(globals, ctx, f, implicit, args, expected, *span)
        }
        Expr::Method { .. } => elab_method(globals, ctx, expr, Some(expected)).map(|(tm, _)| tm),
        Expr::Record { name, fields, span } => {
            elab_record(globals, ctx, name, fields, Some(expected), *span).map(|(tm, _)| tm)
        }
        Expr::BinOp { op, lhs, rhs, span } => {
            elab_binop_check(globals, ctx, *op, lhs, rhs, *span, expected)
        }
        Expr::Match(scrut, arms, span) => {
            let (tm, _ty) = elab_match(globals, ctx, scrut, arms, Some(expected), *span)?;
            Ok(tm)
        }
        Expr::Ascribe(e, ty, _) => {
            let tm_ty = elab_type(globals, ctx, ty)?;
            let v = eval(globals, &ctx.env, &tm_ty);
            let tm = elab_check(globals, ctx, e, &v)?;
            if conv_ty(globals, ctx.level(), &v, expected) {
                Ok(tm)
            } else {
                let found = crate::pretty::show_val(globals, ctx.level(), &v);
                let want = crate::pretty::show_val(globals, ctx.level(), expected);
                Err(Error::at(
                    expr.span(),
                    format!("type mismatch: expected `{}`, found `{}`", want, found),
                ))
            }
        }
        Expr::Block(b) => elab_block_check(globals, ctx, b, expected),
        Expr::Borrow { span, .. } => Err(Error::at(
            *span,
            "`&`/`&mut` are parameter/return modes; call sites borrow automatically",
        )),
        Expr::Paren(e, _) => elab_check(globals, ctx, e, expected),
        _ => infer_and_check(globals, ctx, expr, expected),
    }
}

fn infer_and_check(globals: &Globals, ctx: &mut Ctx, expr: &Expr, expected: &V) -> Result<RcTm> {
    let (tm, ty) = elab_infer(globals, ctx, expr)?;
    if conv_ty(globals, ctx.level(), &ty, expected) {
        return Ok(tm);
    }
    let k = leading_implicit_count(globals, ctx.level(), &ty);
    if k > 0 {
        let call = ImplicitCall {
            f_tm: &tm,
            f_ty: &ty,
            args: &[],
            expected: Some(expected),
            span: expr.span(),
        };
        match try_implicit_app(globals, ctx, &call, k) {
            ImplicitResult::Ok(tm, ty) if conv_ty(globals, ctx.level(), &ty, expected) => {
                return Ok(tm);
            }
            ImplicitResult::Failed(err) => return Err(err),
            _ => {}
        }
    }
    let found = crate::pretty::show_val(globals, ctx.level(), &ty);
    let want = crate::pretty::show_val(globals, ctx.level(), expected);
    Err(Error::at(
        expr.span(),
        format!("type mismatch: expected `{}`, found `{}`", want, found),
    ))
}

fn choose_app_ctor(
    globals: &Globals,
    name: &str,
    arity: usize,
    span: Span,
) -> Result<Option<String>> {
    let simple = name.trim_start_matches(resolve::AMBIG_PREFIX);
    let mut ctors: Vec<String> = resolve::ambiguous_candidates(globals, name)
        .into_iter()
        .filter(|key| {
            globals
                .get_ctor(key)
                .is_some_and(|ctor| ctor.num_fields == arity)
        })
        .collect();
    ctors.sort();
    ctors.dedup();
    match ctors.len() {
        0 => Ok(None),
        1 => Ok(Some(ctors.remove(0))),
        _ => Err(Error::at(
            span,
            format!(
                "`{}` names more than one constructor with {} field(s); qualify it",
                simple, arity
            ),
        )),
    }
}

fn choose_ambiguous_name(
    globals: &Globals,
    name: &str,
    expected: &V,
    span: Span,
) -> Result<String> {
    let simple = name.trim_start_matches(resolve::AMBIG_PREFIX);
    let mut candidates = resolve::ambiguous_candidates(globals, name);
    if candidates.is_empty() {
        return Err(Error::at(span, format!("unknown name `{}`", simple)));
    }
    candidates.sort();
    let expected = force(globals, expected.clone());
    if let Val::Ind(enum_name, _) = &*expected {
        for key in &candidates {
            if let Some(info) = globals.get_ctor(key)
                && &info.enum_name == enum_name
            {
                return Ok(key.clone());
            }
        }
    }
    if matches!(&*expected, Val::Type(_) | Val::Prop) {
        for key in &candidates {
            if globals.get_enum(key).is_some() {
                return Ok(key.clone());
            }
        }
    }
    Err(Error::at(
        span,
        format!(
            "`{}` is ambiguous (could be {}); use it where the expected type is known",
            simple,
            candidates.join(" or ")
        ),
    ))
}

fn elab_ctor_fields(
    globals: &Globals,
    ctx: &mut Ctx,
    ci: &CtorInfo,
    param_vals: &[V],
    args: &[Expr],
    span: Span,
) -> Result<(Vec<RcTm>, V)> {
    if args.len() != ci.num_fields {
        return Err(Error::at(
            span,
            format!(
                "constructor `{}` takes {} field(s), got {}",
                ci.name,
                ci.num_fields,
                args.len()
            ),
        ));
    }
    let mut field_ty = eval(globals, &Vec::new(), &ci.ty);
    for p in param_vals {
        field_ty = apply_pi(globals, field_ty, p.clone())
            .ok_or_else(|| Error::new("constructor parameter mismatch"))?;
    }
    let mut field_tms = Vec::new();
    for arg in args {
        let ft = force(globals, field_ty);
        let (dom, closure) = match &*ft {
            Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
            _ => return Err(Error::new("constructor field mismatch")),
        };
        check_owned_use(globals, ctx, arg)?;
        let tm = elab_check(globals, ctx, arg, &dom)?;
        let v = eval(globals, &ctx.env, &tm);
        consume_value(globals, ctx, arg)?;
        field_ty = eval_closure(globals, &closure, v);
        field_tms.push(tm);
    }
    Ok((field_tms, field_ty))
}

fn elab_ctor_check(
    globals: &Globals,
    ctx: &mut Ctx,
    name: &str,
    args: &[Expr],
    expected: &V,
    span: Span,
) -> Result<RcTm> {
    let ci = globals
        .get_ctor(name)
        .cloned()
        .ok_or_else(|| Error::at(span, format!("unknown constructor `{}`", name)))?;
    let expected_f = force(globals, expected.clone());
    let param_vals = match &*expected_f {
        Val::Ind(en, ps) if *en == ci.enum_name => ps.clone(),
        _ => {
            let want = crate::pretty::show_val(globals, ctx.level(), expected);
            return Err(Error::at(
                span,
                format!(
                    "cannot infer the type arguments of `{}` here; expected `{}`",
                    name, want
                ),
            ));
        }
    };
    let (field_tms, result) = elab_ctor_fields(globals, ctx, &ci, &param_vals, args, span)?;
    if !conv(globals, ctx.level(), &result, &expected_f) {
        return Err(Error::at(
            span,
            format!("constructor `{}` does not produce the expected type", name),
        ));
    }
    let mut all: Vec<RcTm> = param_vals
        .iter()
        .map(|p| quote(globals, ctx.level(), p))
        .collect();
    all.extend(field_tms);
    Ok(rc(Tm::Ctor(ci.enum_name.clone(), ci.index, all)))
}

struct MetaSolver<'a> {
    levels: &'a [usize],
    sols: &'a mut std::collections::HashMap<usize, V>,
}

fn elab_ctor_check_metas(
    globals: &Globals,
    ctx: &mut Ctx,
    name: &str,
    args: &[Expr],
    expected: &V,
    meta: &mut MetaSolver<'_>,
    span: Span,
) -> Result<RcTm> {
    let ci = globals
        .get_ctor(name)
        .cloned()
        .ok_or_else(|| Error::at(span, format!("unknown constructor `{}`", name)))?;
    let expected_f = force(globals, expected.clone());
    let param_vals = match &*expected_f {
        Val::Ind(en, ps) if *en == ci.enum_name => ps.clone(),
        _ => {
            let want = crate::pretty::show_val(globals, ctx.level(), expected);
            return Err(Error::at(
                span,
                format!(
                    "cannot infer the type arguments of `{}` here; expected `{}`",
                    name, want
                ),
            ));
        }
    };
    if args.len() != ci.num_fields {
        return Err(Error::at(
            span,
            format!(
                "constructor `{}` takes {} field(s), got {}",
                ci.name,
                ci.num_fields,
                args.len()
            ),
        ));
    }
    let mut field_ty = eval(globals, &Vec::new(), &ci.ty);
    for p in &param_vals {
        field_ty = apply_pi(globals, field_ty, p.clone())
            .ok_or_else(|| Error::new("constructor parameter mismatch"))?;
    }
    let mut field_tms = Vec::new();
    for arg in args {
        let ft = force(globals, field_ty);
        let (dom, closure) = match &*ft {
            Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
            _ => return Err(Error::new("constructor field mismatch")),
        };
        let dom = check::apply_solutions(globals, ctx.level(), meta.levels, meta.sols, &dom);
        let tm = elab_arg_with_metas(globals, ctx, arg, &dom, meta)?;
        let v = eval(globals, &ctx.env, &tm);
        field_ty = eval_closure(globals, &closure, v);
        field_tms.push(tm);
    }
    let result = force(globals, field_ty);
    unify_meta(
        globals,
        ctx.level(),
        meta.levels,
        meta.sols,
        &result,
        &expected_f,
    )?;
    let mut all: Vec<RcTm> = param_vals
        .iter()
        .map(|p| quote(globals, ctx.level(), p))
        .collect();
    all.extend(field_tms);
    Ok(rc(Tm::Ctor(ci.enum_name.clone(), ci.index, all)))
}

fn elab_ctor_infer(
    globals: &Globals,
    ctx: &mut Ctx,
    name: &str,
    args: &[Expr],
    span: Span,
) -> Result<(RcTm, V)> {
    let ci = globals
        .get_ctor(name)
        .cloned()
        .ok_or_else(|| Error::at(span, format!("unknown constructor `{}`", name)))?;
    if ci.num_params != 0 {
        return Err(Error::at(
            span,
            format!(
                "cannot infer the type arguments of `{}`; use it where the expected type is known",
                name
            ),
        ));
    }
    let (field_tms, result) = elab_ctor_fields(globals, ctx, &ci, &[], args, span)?;
    Ok((
        rc(Tm::Ctor(ci.enum_name.clone(), ci.index, field_tms)),
        result,
    ))
}

fn elab_refl(globals: &Globals, ctx: &mut Ctx, expected: &V, span: Span) -> Result<RcTm> {
    let expected = force(globals, expected.clone());
    let (lhs, rhs) = match &*expected {
        Val::Eq(_, lhs, rhs) => (lhs.clone(), rhs.clone()),
        _ => return Err(Error::at(span, "`Refl` can only prove an equality")),
    };
    if !conv(globals, ctx.level(), &lhs, &rhs) {
        let l = crate::pretty::show_val(globals, ctx.level(), &lhs);
        let r = crate::pretty::show_val(globals, ctx.level(), &rhs);
        return Err(Error::at(
            span,
            format!("`Refl` cannot prove `{} == {}` (sides are not equal)", l, r),
        ));
    }
    Ok(rc(Tm::Refl(quote(globals, ctx.level(), &lhs))))
}

fn elab_lam_check(
    globals: &Globals,
    ctx: &mut Ctx,
    binders: &[Binder],
    body: &Expr,
    expected: &V,
    span: Span,
) -> Result<RcTm> {
    let mut pushed = 0;
    let mut doms = Vec::new();
    let mut expected = expected.clone();
    for b in binders {
        let exp = force(globals, expected);
        let (dom_v, closure) = match &*exp {
            Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
            _ => {
                return Err(Error::at(
                    span,
                    "this lambda has more binders than its expected function type",
                ));
            }
        };
        let dom_tm = elab_type(globals, ctx, &b.ty)?;
        let annotated = eval(globals, &ctx.env, &dom_tm);
        if !conv(globals, ctx.level(), &annotated, &dom_v) {
            return Err(Error::at(
                b.span,
                "lambda binder type does not match the expected function type",
            ));
        }
        let name = b
            .name
            .clone()
            .unwrap_or_else(|| format!("_x{}", doms.len()));
        let fresh = ctx.push(name.clone(), dom_v);
        doms.push((name, dom_tm));
        expected = eval_closure(globals, &closure, fresh);
        pushed += 1;
    }
    let body_tm = elab_check(globals, ctx, body, &expected)?;
    for _ in 0..pushed {
        ctx.pop();
    }
    let mut tm = body_tm;
    for (name, dom) in doms.into_iter().rev() {
        tm = lam(name, dom, tm);
    }
    Ok(tm)
}

const MAX_NAT_LITERAL: u64 = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumTy {
    Nat,
    U32,
    F32,
    F64,
}

impl NumTy {
    fn val(self) -> V {
        match self {
            NumTy::Nat => vind("Nat", Vec::new()),
            NumTy::U32 => vprimty(PrimTy::U32),
            NumTy::F32 => vprimty(PrimTy::F32),
            NumTy::F64 => vprimty(PrimTy::F64),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EqTy {
    Nat,
    U32,
    F32,
    F64,
    Bool,
    Str,
    Bytes,
    Unit,
}

fn vbool() -> V {
    vind("Bool", Vec::new())
}

fn classify_num_ty(globals: &Globals, ty: &V) -> Option<NumTy> {
    let ty = force(globals, ty.clone());
    match &*ty {
        Val::Ind(name, args) if name == "Nat" && args.is_empty() => Some(NumTy::Nat),
        Val::PrimTy(PrimTy::U32) => Some(NumTy::U32),
        Val::PrimTy(PrimTy::F32) => Some(NumTy::F32),
        Val::PrimTy(PrimTy::F64) => Some(NumTy::F64),
        _ => None,
    }
}

fn classify_eq_ty(globals: &Globals, ty: &V) -> Option<EqTy> {
    let ty = force(globals, ty.clone());
    match &*ty {
        Val::Ind(name, args) if args.is_empty() => match name.as_str() {
            "Nat" => Some(EqTy::Nat),
            "Bool" => Some(EqTy::Bool),
            "Unit" => Some(EqTy::Unit),
            _ => None,
        },
        Val::PrimTy(PrimTy::U32) => Some(EqTy::U32),
        Val::PrimTy(PrimTy::F32) => Some(EqTy::F32),
        Val::PrimTy(PrimTy::F64) => Some(EqTy::F64),
        Val::PrimTy(PrimTy::String) => Some(EqTy::Str),
        Val::PrimTy(PrimTy::Bytes) => Some(EqTy::Bytes),
        _ => None,
    }
}

fn is_ambiguous_numeral(expr: &Expr) -> bool {
    match expr {
        Expr::Numeral(_, None, _) => true,
        Expr::Float(raw, _) => float_suffix(raw) == 0,
        Expr::Neg(inner, _) => is_ambiguous_numeral(inner),
        Expr::Paren(e, _) => is_ambiguous_numeral(e),
        _ => false,
    }
}

fn is_float_like(expr: &Expr) -> bool {
    match expr {
        Expr::Float(_, _) => true,
        Expr::Neg(inner, _) => is_float_like(inner),
        Expr::Paren(e, _) => is_float_like(e),
        _ => false,
    }
}

fn float_suffix(raw: &str) -> u32 {
    if raw.ends_with("f32") {
        1
    } else if raw.ends_with("f64") {
        2
    } else {
        0
    }
}

fn float_body(raw: &str) -> String {
    let suffix = float_suffix(raw);
    let body = if suffix == 0 {
        raw
    } else {
        &raw[..raw.len() - 3]
    };
    body.chars().filter(|c| *c != '_').collect()
}

fn elab_float(raw: &str, expected_name: &str, span: Span) -> Result<(RcTm, V)> {
    let suffix = float_suffix(raw);
    let body = float_body(raw);
    if suffix == 1 {
        if !expected_name.is_empty() && expected_name != "F32" {
            return Err(Error::at(
                span,
                format!(
                    "float literal suffix `f32` does not match type `{}`",
                    expected_name
                ),
            ));
        }
        let value = body
            .parse::<f32>()
            .map_err(|_| Error::at(span, "invalid float literal"))?;
        if !value.is_finite() {
            return Err(Error::at(span, "float literal is out of range for `F32`"));
        }
        Ok((
            prim_lit(PrimLit::F32(value.to_bits())),
            vprimty(PrimTy::F32),
        ))
    } else if suffix == 2 {
        if !expected_name.is_empty() && expected_name != "F64" {
            return Err(Error::at(
                span,
                format!(
                    "float literal suffix `f64` does not match type `{}`",
                    expected_name
                ),
            ));
        }
        let value = body
            .parse::<f64>()
            .map_err(|_| Error::at(span, "invalid float literal"))?;
        if !value.is_finite() {
            return Err(Error::at(span, "float literal is out of range for `F64`"));
        }
        Ok((
            prim_lit(PrimLit::F64(value.to_bits())),
            vprimty(PrimTy::F64),
        ))
    } else if expected_name == "F32" {
        let value = body
            .parse::<f32>()
            .map_err(|_| Error::at(span, "invalid float literal"))?;
        if !value.is_finite() {
            return Err(Error::at(span, "float literal is out of range for `F32`"));
        }
        Ok((
            prim_lit(PrimLit::F32(value.to_bits())),
            vprimty(PrimTy::F32),
        ))
    } else {
        let value = body
            .parse::<f64>()
            .map_err(|_| Error::at(span, "invalid float literal"))?;
        if !value.is_finite() {
            return Err(Error::at(span, "float literal is out of range for `F64`"));
        }
        Ok((
            prim_lit(PrimLit::F64(value.to_bits())),
            vprimty(PrimTy::F64),
        ))
    }
}

fn expected_float_name(globals: &Globals, expected: &V) -> String {
    let expected = force(globals, expected.clone());
    match &*expected {
        Val::PrimTy(PrimTy::F32) => "F32".to_string(),
        Val::PrimTy(PrimTy::F64) => "F64".to_string(),
        _ => String::new(),
    }
}

fn elab_float_check(
    globals: &Globals,
    ctx: &Ctx,
    raw: &str,
    span: Span,
    expected: &V,
) -> Result<RcTm> {
    let expected = force(globals, expected.clone());
    let name = expected_float_name(globals, &expected);
    let (tm, ty) = elab_float(raw, &name, span)?;
    if conv_ty(globals, ctx.level(), &ty, &expected) {
        Ok(tm)
    } else {
        let found = crate::pretty::show_val(globals, ctx.level(), &ty);
        let want = crate::pretty::show_val(globals, ctx.level(), &expected);
        Err(Error::at(
            span,
            format!("type mismatch: expected `{}`, found `{}`", want, found),
        ))
    }
}

fn elab_neg_infer(globals: &Globals, ctx: &mut Ctx, inner: &Expr, span: Span) -> Result<(RcTm, V)> {
    let (tm, ty) = elab_infer(globals, ctx, inner)?;
    let ty = force(globals, ty);
    match &*ty {
        Val::PrimTy(PrimTy::F32) => Ok((prim_op(PrimOp::F32Neg, vec![tm]), vprimty(PrimTy::F32))),
        Val::PrimTy(PrimTy::F64) => Ok((prim_op(PrimOp::F64Neg, vec![tm]), vprimty(PrimTy::F64))),
        _ => {
            let found = crate::pretty::show_val(globals, ctx.level(), &ty);
            Err(Error::at(
                span,
                format!("unary `-` is not defined for type `{}`", found),
            ))
        }
    }
}

fn elab_neg_check(
    globals: &Globals,
    ctx: &mut Ctx,
    inner: &Expr,
    span: Span,
    expected: &V,
) -> Result<RcTm> {
    let expected = force(globals, expected.clone());
    match &*expected {
        Val::PrimTy(PrimTy::F32) => {
            let tm = elab_check(globals, ctx, inner, &expected)?;
            Ok(prim_op(PrimOp::F32Neg, vec![tm]))
        }
        Val::PrimTy(PrimTy::F64) => {
            let tm = elab_check(globals, ctx, inner, &expected)?;
            Ok(prim_op(PrimOp::F64Neg, vec![tm]))
        }
        _ => {
            let (tm, ty) = elab_neg_infer(globals, ctx, inner, span)?;
            if conv_ty(globals, ctx.level(), &ty, &expected) {
                Ok(tm)
            } else {
                let found = crate::pretty::show_val(globals, ctx.level(), &ty);
                let want = crate::pretty::show_val(globals, ctx.level(), &expected);
                Err(Error::at(
                    span,
                    format!("type mismatch: expected `{}`, found `{}`", want, found),
                ))
            }
        }
    }
}

fn elab_numeral_infer(n: u64, suffix: Option<NumSuffix>, span: Span) -> Result<(RcTm, V)> {
    match suffix {
        Some(NumSuffix::U32) => {
            let word = u32::try_from(n).map_err(|_| Error::at(span, "u32 literal is too large"))?;
            Ok((prim_lit(PrimLit::U32(word)), vprimty(PrimTy::U32)))
        }
        None => Err(Error::at(
            span,
            "cannot infer the type of this numeral; add an annotation, an ascription, or the `u32` suffix",
        )),
    }
}

fn elab_numeral_check(
    globals: &Globals,
    ctx: &Ctx,
    n: u64,
    suffix: Option<NumSuffix>,
    span: Span,
    expected: &V,
) -> Result<RcTm> {
    if let Some(NumSuffix::U32) = suffix {
        let word = u32::try_from(n).map_err(|_| Error::at(span, "u32 literal is too large"))?;
        let tm = prim_lit(PrimLit::U32(word));
        if conv_ty(globals, ctx.level(), &vprimty(PrimTy::U32), expected) {
            return Ok(tm);
        }
        let want = crate::pretty::show_val(globals, ctx.level(), expected);
        return Err(Error::at(
            span,
            format!(
                "literal suffix `u32` conflicts with expected type `{}`",
                want
            ),
        ));
    }
    let expected = force(globals, expected.clone());
    match &*expected {
        Val::Ind(name, args) if name == "Nat" && args.is_empty() => nat_literal(globals, n, span),
        Val::PrimTy(PrimTy::U32) => {
            let word =
                u32::try_from(n).map_err(|_| Error::at(span, "literal does not fit in `U32`"))?;
            Ok(prim_lit(PrimLit::U32(word)))
        }
        Val::Neutral(_) => Err(Error::at(
            span,
            "cannot infer the type of this numeral; add an annotation, an ascription, or the `u32` suffix",
        )),
        _ => {
            let want = crate::pretty::show_val(globals, ctx.level(), &expected);
            Err(Error::at(
                span,
                format!("numeric literal cannot have type `{}`", want),
            ))
        }
    }
}

fn num_ty_or_error(globals: &Globals, ctx: &Ctx, span: Span, op: BinOp, ty: &V) -> Result<NumTy> {
    classify_num_ty(globals, ty).ok_or_else(|| {
        let found = crate::pretty::show_val(globals, ctx.level(), ty);
        Error::at(
            span,
            format!(
                "operator `{}` requires `Nat`, `U32`, `F32`, or `F64`, found `{}`",
                op.symbol(),
                found
            ),
        )
    })
}

fn elab_numeric_operands(
    globals: &Globals,
    ctx: &mut Ctx,
    op: BinOp,
    lhs: &Expr,
    rhs: &Expr,
    span: Span,
    hint: Option<&V>,
) -> Result<(RcTm, RcTm, NumTy)> {
    if let Some(ty) = hint
        && let Some(num) = classify_num_ty(globals, ty)
    {
        let a = elab_check(globals, ctx, lhs, ty)?;
        let b = elab_check(globals, ctx, rhs, ty)?;
        return Ok((a, b, num));
    }
    if !is_ambiguous_numeral(lhs) {
        let (a, ty) = elab_infer(globals, ctx, lhs)?;
        let num = num_ty_or_error(globals, ctx, span, op, &ty)?;
        let b = elab_check(globals, ctx, rhs, &ty)?;
        return Ok((a, b, num));
    }
    if !is_ambiguous_numeral(rhs) {
        let (b, ty) = elab_infer(globals, ctx, rhs)?;
        let num = num_ty_or_error(globals, ctx, span, op, &ty)?;
        let a = elab_check(globals, ctx, lhs, &ty)?;
        return Ok((a, b, num));
    }
    if is_float_like(lhs) || is_float_like(rhs) {
        let f64_ty = vprimty(PrimTy::F64);
        let a = elab_check(globals, ctx, lhs, &f64_ty)?;
        let b = elab_check(globals, ctx, rhs, &f64_ty)?;
        return Ok((a, b, NumTy::F64));
    }
    let nat_ty = vind("Nat", Vec::new());
    let a = elab_check(globals, ctx, lhs, &nat_ty)?;
    let b = elab_check(globals, ctx, rhs, &nat_ty)?;
    Ok((a, b, NumTy::Nat))
}

fn prim_op_of(op: BinOp) -> PrimOp {
    match op {
        BinOp::Add => PrimOp::Add,
        BinOp::Sub => PrimOp::Sub,
        BinOp::Mul => PrimOp::Mul,
        BinOp::Div => PrimOp::Div,
        BinOp::Rem => PrimOp::Rem,
        BinOp::And => PrimOp::And,
        BinOp::Or => PrimOp::Or,
        BinOp::Xor => PrimOp::Xor,
        BinOp::Shl => PrimOp::Shl,
        BinOp::Shr => PrimOp::Shr,
        BinOp::Lt => PrimOp::Lt,
        BinOp::Le => PrimOp::Le,
        BinOp::Gt => PrimOp::Gt,
        BinOp::Ge => PrimOp::Ge,
        BinOp::Eq => PrimOp::Eq,
        BinOp::Ne => PrimOp::Ne,
    }
}

fn nat_op_name(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "nat_add",
        BinOp::Sub => "nat_sub",
        BinOp::Mul => "nat_mul",
        BinOp::Div => "nat_div",
        BinOp::Rem => "nat_rem",
        BinOp::And => "nat_and",
        BinOp::Or => "nat_or",
        BinOp::Xor => "nat_xor",
        BinOp::Shl => "nat_shl",
        BinOp::Shr => "nat_shr",
        BinOp::Lt => "nat_lt",
        BinOp::Le => "nat_le",
        BinOp::Gt => "nat_gt",
        BinOp::Ge => "nat_ge",
        BinOp::Eq => "nat_eq",
        BinOp::Ne => "nat_ne",
    }
}

fn prelude_call(globals: &Globals, name: &str, a: RcTm, b: RcTm, span: Span) -> Result<RcTm> {
    if globals.get_ty(name).is_none() {
        return Err(Error::at(
            span,
            format!("internal: missing prelude function `{}`", name),
        ));
    }
    Ok(app(app(const_(name), a), b))
}

fn float_binop(ty_name: &str, op: BinOp) -> Option<PrimOp> {
    let stem = match op {
        BinOp::Add => "add",
        BinOp::Sub => "sub",
        BinOp::Mul => "mul",
        BinOp::Div => "div",
        BinOp::Rem => "rem",
        BinOp::Lt => "lt",
        BinOp::Le => "le",
        BinOp::Gt => "gt",
        BinOp::Ge => "ge",
        BinOp::Eq => "eq",
        BinOp::Ne => "ne",
        _ => return None,
    };
    PrimOp::from_name(&format!("{}_{}", ty_name, stem))
}

fn numeric_call(
    globals: &Globals,
    op: BinOp,
    a: RcTm,
    b: RcTm,
    ty: NumTy,
    span: Span,
) -> Result<RcTm> {
    match ty {
        NumTy::U32 => Ok(prim_op(prim_op_of(op), vec![a, b])),
        NumTy::Nat => prelude_call(globals, nat_op_name(op), a, b, span),
        NumTy::F32 => match float_binop("f32", op) {
            Some(prim) => Ok(prim_op(prim, vec![a, b])),
            None => Err(Error::at(
                span,
                format!("operator `{}` is not defined for `F32`", op.symbol()),
            )),
        },
        NumTy::F64 => match float_binop("f64", op) {
            Some(prim) => Ok(prim_op(prim, vec![a, b])),
            None => Err(Error::at(
                span,
                format!("operator `{}` is not defined for `F64`", op.symbol()),
            )),
        },
    }
}

fn eq_ty_or_error(globals: &Globals, ctx: &Ctx, span: Span, ty: &V) -> Result<EqTy> {
    classify_eq_ty(globals, ty).ok_or_else(|| {
        let found = crate::pretty::show_val(globals, ctx.level(), ty);
        Error::at(
            span,
            format!("boolean equality is not defined for type `{}`", found),
        )
    })
}

fn equality_call(
    globals: &Globals,
    op: BinOp,
    ty: EqTy,
    a: RcTm,
    b: RcTm,
    span: Span,
) -> Result<RcTm> {
    let negated = op == BinOp::Ne;
    let name = match (ty, negated) {
        (EqTy::Nat, false) => "nat_eq",
        (EqTy::Nat, true) => "nat_ne",
        (EqTy::Bool, false) => "bool_eq",
        (EqTy::Bool, true) => "bool_ne",
        (EqTy::Unit, false) => "unit_eq",
        (EqTy::Unit, true) => "unit_ne",
        (EqTy::F32, false) => return Ok(prim_op(PrimOp::F32Eq, vec![a, b])),
        (EqTy::F32, true) => return Ok(prim_op(PrimOp::F32Ne, vec![a, b])),
        (EqTy::F64, false) => return Ok(prim_op(PrimOp::F64Eq, vec![a, b])),
        (EqTy::F64, true) => return Ok(prim_op(PrimOp::F64Ne, vec![a, b])),
        (EqTy::Str, false) => return Ok(prim_op(PrimOp::StrEq, vec![a, b])),
        (EqTy::Str, true) => return Ok(prim_op(PrimOp::StrNe, vec![a, b])),
        (EqTy::Bytes, false) => return Ok(prim_op(PrimOp::BytesEq, vec![a, b])),
        (EqTy::Bytes, true) => return Ok(prim_op(PrimOp::BytesNe, vec![a, b])),
        (EqTy::U32, false) => return Ok(prim_op(PrimOp::Eq, vec![a, b])),
        (EqTy::U32, true) => return Ok(prim_op(PrimOp::Ne, vec![a, b])),
    };
    prelude_call(globals, name, a, b, span)
}

fn elab_equality_op(
    globals: &Globals,
    ctx: &mut Ctx,
    op: BinOp,
    lhs: &Expr,
    rhs: &Expr,
    span: Span,
) -> Result<RcTm> {
    let (a, b, ty) = if !is_ambiguous_numeral(lhs) {
        let (a, ty) = elab_infer(globals, ctx, lhs)?;
        let b = elab_check(globals, ctx, rhs, &ty)?;
        (a, b, ty)
    } else if !is_ambiguous_numeral(rhs) {
        let (b, ty) = elab_infer(globals, ctx, rhs)?;
        let a = elab_check(globals, ctx, lhs, &ty)?;
        (a, b, ty)
    } else if is_float_like(lhs) || is_float_like(rhs) {
        let f64_ty = vprimty(PrimTy::F64);
        let a = elab_check(globals, ctx, lhs, &f64_ty)?;
        let b = elab_check(globals, ctx, rhs, &f64_ty)?;
        (a, b, f64_ty)
    } else {
        let nat_ty = vind("Nat", Vec::new());
        let a = elab_check(globals, ctx, lhs, &nat_ty)?;
        let b = elab_check(globals, ctx, rhs, &nat_ty)?;
        (a, b, nat_ty)
    };
    let eq_ty = eq_ty_or_error(globals, ctx, span, &ty)?;
    equality_call(globals, op, eq_ty, a, b, span)
}

fn elab_binop_infer(
    globals: &Globals,
    ctx: &mut Ctx,
    op: BinOp,
    lhs: &Expr,
    rhs: &Expr,
    span: Span,
) -> Result<(RcTm, V)> {
    if op.is_equality() {
        let tm = elab_equality_op(globals, ctx, op, lhs, rhs, span)?;
        return Ok((tm, vbool()));
    }
    let (a, b, num) = elab_numeric_operands(globals, ctx, op, lhs, rhs, span, None)?;
    let tm = numeric_call(globals, op, a, b, num, span)?;
    let ty = if op.is_comparison() {
        vbool()
    } else {
        num.val()
    };
    Ok((tm, ty))
}

fn elab_binop_check(
    globals: &Globals,
    ctx: &mut Ctx,
    op: BinOp,
    lhs: &Expr,
    rhs: &Expr,
    span: Span,
    expected: &V,
) -> Result<RcTm> {
    if op.is_equality() {
        let tm = elab_equality_op(globals, ctx, op, lhs, rhs, span)?;
        return expect_ty(globals, ctx, span, tm, vbool(), expected);
    }
    let hint = if op.is_comparison() {
        None
    } else {
        Some(expected)
    };
    let (a, b, num) = elab_numeric_operands(globals, ctx, op, lhs, rhs, span, hint)?;
    let tm = numeric_call(globals, op, a, b, num, span)?;
    let ty = if op.is_comparison() {
        vbool()
    } else {
        num.val()
    };
    expect_ty(globals, ctx, span, tm, ty, expected)
}

fn expect_ty(
    globals: &Globals,
    ctx: &Ctx,
    span: Span,
    tm: RcTm,
    found: V,
    expected: &V,
) -> Result<RcTm> {
    if conv_ty(globals, ctx.level(), &found, expected) {
        return Ok(tm);
    }
    let found = crate::pretty::show_val(globals, ctx.level(), &found);
    let want = crate::pretty::show_val(globals, ctx.level(), expected);
    Err(Error::at(
        span,
        format!("type mismatch: expected `{}`, found `{}`", want, found),
    ))
}

fn nat_literal(globals: &Globals, n: u64, span: Span) -> Result<RcTm> {
    if n > MAX_NAT_LITERAL {
        return Err(Error::at(
            span,
            format!(
                "`Nat` literal is too large (limit {}); use a `u32` literal",
                MAX_NAT_LITERAL
            ),
        ));
    }
    let info = globals
        .get_enum("Nat")
        .ok_or_else(|| Error::at(span, "numeric literals require the `Nat` type"))?;
    let zero = info
        .ctors
        .iter()
        .position(|c| c.name == "Zero")
        .ok_or_else(|| Error::at(span, "`Nat` must have a `Zero` constructor"))?;
    let succ = info
        .ctors
        .iter()
        .position(|c| c.name == "Succ")
        .ok_or_else(|| Error::at(span, "`Nat` must have a `Succ` constructor"))?;
    let mut tm = rc(Tm::Ctor("Nat".to_string(), zero, Vec::new()));
    for _ in 0..n {
        tm = rc(Tm::Ctor("Nat".to_string(), succ, vec![tm]));
    }
    Ok(tm)
}

fn ctor_domain_types(
    globals: &Globals,
    ctx: &Ctx,
    ctor: &CtorInfo,
    params: &[V],
) -> Result<Vec<V>> {
    let mut field_ty = eval(globals, &Vec::new(), &ctor.ty);
    for p in params {
        field_ty = apply_pi(globals, field_ty, p.clone())
            .ok_or_else(|| Error::new("match: constructor parameter mismatch"))?;
    }
    let mut out = Vec::with_capacity(ctor.num_fields);
    for j in 0..ctor.num_fields {
        let ft = force(globals, field_ty);
        let (dom, closure) = match &*ft {
            Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
            _ => return Err(Error::new("match: constructor field mismatch")),
        };
        out.push(dom);
        field_ty = eval_closure(globals, &closure, vvar(ctx.level() + j));
    }
    Ok(out)
}

fn validate_anon_ctor_types(
    globals: &Globals,
    ctx: &Ctx,
    info: &EnumInfo,
    params: &[V],
    arity: usize,
    span: Span,
) -> Result<Vec<usize>> {
    let mut matching = Vec::new();
    for (i, ctor) in info.ctors.iter().enumerate() {
        if ctor.num_fields == arity {
            matching.push(i);
        }
    }
    if matching.is_empty() {
        return Err(Error::at(
            span,
            format!(
                "anonymous constructor pattern `_(...)` matches no constructors of `{}`",
                info.name
            ),
        ));
    }
    let level = ctx.level() + arity;
    let first = ctor_domain_types(globals, ctx, &info.ctors[matching[0]], params)?;
    for &i in &matching[1..] {
        let tys = ctor_domain_types(globals, ctx, &info.ctors[i], params)?;
        for (a, b) in first.iter().zip(tys.iter()) {
            if !conv(globals, level, a, b) {
                return Err(Error::at(
                    span,
                    "anonymous constructor pattern `_(...)` requires matching field types across constructors",
                ));
            }
        }
    }
    Ok(matching)
}

fn validate_anon_rows_boot(
    globals: &Globals,
    ctx: &Ctx,
    col_ty: &V,
    rows: &[MatchRow<'_>],
) -> Result<()> {
    let Val::Ind(enum_name, params) = &**col_ty else {
        return Ok(());
    };
    let Some(info) = globals.get_enum(enum_name) else {
        return Ok(());
    };
    for row in rows {
        if let Pattern::Ctor(name, subpats, span) = &row.pats[0] {
            if name == "_" {
                validate_anon_ctor_types(globals, ctx, info, params, subpats.len(), *span)?;
            }
        }
    }
    Ok(())
}

fn simplify_pattern(pattern: &mut Pattern) {
    if let Pattern::Ctor(name, subpats, _) = pattern {
        let simple = name.rsplit("::").next().unwrap_or(name).to_string();
        *name = simple;
        for subpat in subpats {
            simplify_pattern(subpat);
        }
    }
}

fn elab_match(
    globals: &Globals,
    ctx: &mut Ctx,
    scrut: &Expr,
    arms: &[Arm],
    expected: Option<&V>,
    span: Span,
) -> Result<(RcTm, V)> {
    let (scrut_tm, scrut_ty) = elab_infer(globals, ctx, scrut)?;
    consume_value(globals, ctx, scrut)?;
    let scrut_ty = force(globals, scrut_ty);
    check_struct_borrow_match(globals, ctx, scrut, &scrut_ty)?;

    if let Val::Eq(eq_ty, eq_lhs, eq_rhs) = &*scrut_ty {
        return elab_eq_match(
            globals,
            ctx,
            EqMatchData {
                proof: scrut_tm,
                ty: eq_ty.clone(),
                lhs: eq_lhs.clone(),
                rhs: eq_rhs.clone(),
            },
            arms,
            expected,
            span,
        );
    }

    if let Val::TupTy(tys) = &*scrut_ty {
        let arms: Vec<Arm> = arms
            .iter()
            .map(|arm| {
                let mut arm = arm.clone();
                simplify_pattern(&mut arm.pattern);
                arm
            })
            .collect();
        for arm in &arms {
            match &arm.pattern {
                Pattern::Tup(subpats, aspan) => {
                    if subpats.len() != tys.len() {
                        return Err(Error::at(
                            *aspan,
                            format!(
                                "tuple pattern has {} component(s), but the value has {}",
                                subpats.len(),
                                tys.len()
                            ),
                        ));
                    }
                }
                Pattern::Var(..) | Pattern::Wild(..) => {}
                Pattern::Ctor(_, _, aspan) => {
                    return Err(Error::at(
                        *aspan,
                        "a constructor pattern requires an enum value",
                    ));
                }
            }
        }
        let rows: Vec<MatchRow> = arms
            .iter()
            .map(|arm| MatchRow {
                pats: vec![arm.pattern.clone()],
                arm,
                bindings: Vec::new(),
            })
            .collect();
        let columns = [MatchColumn {
            ty: scrut_ty.clone(),
            value: eval(globals, &ctx.env, &scrut_tm),
        }];
        return elab_matrix(globals, ctx, &columns, &rows, expected, span);
    }

    let (enum_name, params) = match &*scrut_ty {
        Val::Ind(name, args) => (name.clone(), args.clone()),
        _ => {
            return Err(Error::at(
                span,
                "the tested value is not an enum or an equality proof",
            ));
        }
    };
    let info = match globals.get_enum(&enum_name) {
        Some(i) => i.clone(),
        None => return Err(Error::at(span, format!("unknown enum `{}`", enum_name))),
    };

    // Refine each constructor's result indices against the scrutinee type.
    // This decides which constructors can produce a value of this type and
    // which field indices are forced by the scrutinee's indices.
    let mut refinements = Vec::with_capacity(info.ctors.len());
    for ctor in &info.ctors {
        refinements.push(check::refine_ctor(globals, ctx, ctor, &params, &scrut_ty)?);
    }

    // Resolved patterns carry canonical `Enum::Variant` keys; branch matching
    // works with the variant names that the kernel stores per enum.
    let arms: Vec<Arm> = arms
        .iter()
        .map(|arm| {
            let mut arm = arm.clone();
            simplify_pattern(&mut arm.pattern);
            arm
        })
        .collect();
    let arms = &arms[..];

    // A single variable/wildcard arm is an irrefutable binding.
    if arms.len() == 1 && matches!(arms[0].pattern, Pattern::Var(..) | Pattern::Wild(..)) {
        let name = match &arms[0].pattern {
            Pattern::Var(n, _) => n.clone(),
            _ => "_".to_string(),
        };
        let dom = quote(globals, ctx.level(), &scrut_ty);
        ctx.push(name.clone(), scrut_ty.clone());
        let (body_tm, body_ty) = match expected {
            Some(exp) => (elab_check(globals, ctx, &arms[0].body, exp)?, exp.clone()),
            None => elab_infer(globals, ctx, &arms[0].body)?,
        };
        let ty = match expected {
            Some(exp) => exp.clone(),
            None => {
                let saved = [(name.clone(), dom.clone(), scrut_tm.clone())];
                type_after_bindings(globals, ctx, &saved, &body_ty)?
            }
        };
        ctx.pop();
        let tm = app(lam(name, dom, body_tm), scrut_tm);
        return Ok((tm, ty));
    }

    // A trailing wildcard arm is a fallback that applies to every
    // constructor group. It must be last: earlier wildcards would make the
    // arms after them unreachable.
    let (arms, fallback) =
        if arms.len() > 1 && matches!(arms[arms.len() - 1].pattern, Pattern::Wild(..)) {
            (&arms[..arms.len() - 1], Some(&arms[arms.len() - 1]))
        } else {
            (arms, None)
        };

    // Group arms by constructor, preserving source order inside each group.
    // Multiple arms for one constructor are allowed; the matrix compiler
    // below decides which of them applies.
    let mut groups: Vec<Vec<&Arm>> = vec![Vec::new(); info.ctors.len()];
    for arm in arms {
        match &arm.pattern {
            Pattern::Ctor(cname, subpats, aspan) if cname == "_" => {
                let matching =
                    validate_anon_ctor_types(globals, ctx, &info, &params, subpats.len(), *aspan)?;
                for idx in matching {
                    groups[idx].push(arm);
                }
            }
            Pattern::Ctor(cname, subpats, aspan) => {
                let idx = match info.ctors.iter().position(|c| c.name == *cname) {
                    Some(i) => i,
                    None => {
                        return Err(Error::at(
                            *aspan,
                            format!("`{}` is not a constructor of `{}`", cname, enum_name),
                        ));
                    }
                };
                if subpats.len() != info.ctors[idx].num_fields {
                    return Err(Error::at(
                        *aspan,
                        format!(
                            "constructor `{}` has {} field(s), but the pattern binds {}",
                            cname,
                            info.ctors[idx].num_fields,
                            subpats.len()
                        ),
                    ));
                }
                groups[idx].push(arm);
            }
            Pattern::Wild(wspan) => {
                return Err(Error::at(
                    *wspan,
                    "a wildcard arm must be the last arm of a conditional",
                ));
            }
            _ => {
                return Err(Error::at(
                    arm.span,
                    "a conditional arm must use a constructor pattern (or a single variable pattern)",
                ));
            }
        }
    }
    // Exhaustiveness: every reachable constructor needs an arm. Arms for
    // impossible constructors are accepted but their bodies are not checked,
    // because no value of this scrutinee type can use them.
    for (i, group) in groups.iter().enumerate() {
        if group.is_empty() && refinements[i].possible && fallback.is_none() {
            return Err(Error::at(
                span,
                format!(
                    "conditional is not exhaustive: missing constructor `{}`; add an `else` branch",
                    info.ctors[i].name
                ),
            ));
        }
    }

    let expected = expected.cloned();
    let mut bodies: Vec<Option<RcTm>> = vec![None; info.ctors.len()];
    let mut joined_moved = ctx.moved.clone();
    let (motive, motive_v) = match &expected {
        Some(exp) => {
            let motive = build_motive(globals, ctx, &scrut_tm, &scrut_ty, exp);
            let motive_v = eval(globals, &ctx.env, &motive);
            for (idx, ctor) in info.ctors.iter().enumerate() {
                if !refinements[idx].possible {
                    continue;
                }
                let target = CtorTarget {
                    enum_name: &enum_name,
                    params: &params,
                    idx,
                    ctor,
                    refinement: &refinements[idx],
                };
                let (body, _, moved) = compile_ctor_group(
                    globals,
                    ctx,
                    &target,
                    GroupArms {
                        arms: &groups[idx],
                        fallback,
                    },
                    Some(&motive_v),
                    Some(exp),
                    span,
                )?;
                union_moved_bits(&mut joined_moved, &moved);
                bodies[idx] = Some(body);
            }
            (motive, motive_v)
        }
        None => {
            let mut inferred: Option<V> = None;
            for (idx, ctor) in info.ctors.iter().enumerate() {
                if !refinements[idx].possible {
                    continue;
                }
                let target = CtorTarget {
                    enum_name: &enum_name,
                    params: &params,
                    idx,
                    ctor,
                    refinement: &refinements[idx],
                };
                let (body, body_ty, moved) = compile_ctor_group(
                    globals,
                    ctx,
                    &target,
                    GroupArms {
                        arms: &groups[idx],
                        fallback,
                    },
                    None,
                    None,
                    span,
                )?;
                union_moved_bits(&mut joined_moved, &moved);
                let body_ty =
                    body_ty.ok_or_else(|| Error::new("internal: missing inferred branch type"))?;
                match &inferred {
                    None => inferred = Some(body_ty),
                    Some(t) => {
                        if !conv_ty(globals, ctx.level(), t, &body_ty) {
                            return Err(Error::at(
                                span,
                                "conditional arms have different result types; add an expected type",
                            ));
                        }
                    }
                }
                bodies[idx] = Some(body);
            }
            let rt = inferred.ok_or_else(|| {
                Error::at(
                    span,
                    "cannot infer the result type of a conditional with no reachable branches; add an expected type",
                )
            })?;
            let dom = quote(globals, ctx.level(), &scrut_ty);
            let body = quote(globals, ctx.level() + 1, &rt);
            let motive = lam("_", dom, body);
            let motive_v = eval(globals, &ctx.env, &motive);
            (motive, motive_v)
        }
    };
    ctx.moved = joined_moved;

    let mut branches = Vec::with_capacity(info.ctors.len());
    for (idx, ctor) in info.ctors.iter().enumerate() {
        if !refinements[idx].possible {
            // The constructor cannot produce a value of this scrutinee type.
            // Keep a placeholder so branch order still matches constructor
            // order; the kernel skips it and code generation omits it.
            branches.push(Branch {
                ctor: ctor.name.clone(),
                binders: ctor.num_fields,
                body: rc(Tm::Prop),
                impossible: true,
            });
            continue;
        }
        let body = bodies[idx]
            .take()
            .ok_or_else(|| Error::new("internal: reachable constructor has no body"))?;
        branches.push(Branch {
            ctor: ctor.name.clone(),
            binders: ctor.num_fields,
            body,
            impossible: false,
        });
    }

    let scrut_v = eval(globals, &ctx.env, &scrut_tm);
    let tm = rc(Tm::Match {
        motive,
        scrut: scrut_tm,
        branches,
    });
    let ty = vapp(globals, motive_v, scrut_v);
    Ok((tm, ty))
}

/// A branch-local context together with the index solutions that the
/// constructor refinement determined. The solutions live in the extended
/// context (`ctx` after the constructor fields have been pushed).
struct BranchCtx {
    ctx: Ctx,
    vars: Vec<usize>,
    solutions: std::collections::HashMap<usize, V>,
}

/// Extend the outer context with the constructor's fields and apply the index
/// solutions to every local type and to the branch environment.
///
/// The branch body keeps the same de Bruijn layout; only the types of the
/// locals and their evaluation environment are refined, so a variable may be
/// known to equal a constructor field without the term being rewritten.
fn refine_branch(
    globals: &Globals,
    ctx: &Ctx,
    refinement: &check::CtorRefinement,
    names: &[String],
) -> Result<BranchCtx> {
    if names.len() != refinement.field_tys.len() {
        return Err(Error::new("internal: constructor field mismatch"));
    }
    let mut branch_ctx = ctx.clone();
    for (name, ty) in names.iter().zip(refinement.field_tys.iter()) {
        branch_ctx.push(name.clone(), ty.clone());
    }
    let inner = ctx.level();
    let level = branch_ctx.level();

    let mut vars = Vec::new();
    let mut solutions = std::collections::HashMap::new();
    for (var, value) in &refinement.context_solutions {
        vars.push(*var);
        solutions.insert(*var, value.clone());
    }
    for (j, solution) in refinement.field_solutions.iter().enumerate() {
        if let Some(value) = solution {
            let var = inner + j;
            vars.push(var);
            solutions.insert(var, value.clone());
        }
    }

    for (_, ty) in branch_ctx.locals.iter_mut() {
        *ty = check::apply_solutions(globals, level, &vars, &solutions, ty);
    }
    for (var, value) in &solutions {
        branch_ctx.env[*var] = value.clone();
    }

    Ok(BranchCtx {
        ctx: branch_ctx,
        vars,
        solutions,
    })
}

/// One column of a pattern matrix. The value is a known term in the current
/// context: usually a local variable, but an index solution may make it a
/// constructor application.
#[derive(Clone)]
struct MatchColumn {
    ty: V,
    value: V,
}

/// One remaining arm of a pattern matrix. `bindings` records variables that
/// were bound by irrefutable patterns in earlier columns; they are substituted
/// into the body once the corresponding row is selected.
#[derive(Clone)]
struct MatchRow<'a> {
    pats: Vec<Pattern>,
    arm: &'a Arm,
    bindings: Vec<(String, V, V)>,
}

/// A constructor being elaborated, together with the enum parameters and the
/// index refinement that selected it.
struct CtorTarget<'a> {
    enum_name: &'a str,
    params: &'a [V],
    idx: usize,
    ctor: &'a CtorInfo,
    refinement: &'a check::CtorRefinement,
}

/// The rows of one constructor group: the arms that name the constructor,
/// plus the validated trailing wildcard fallback, if any.
struct GroupArms<'a, 'b> {
    arms: &'a [&'b Arm],
    fallback: Option<&'b Arm>,
}

/// Union branch move bits into the enclosing context's accumulated state.
/// Only the outer context's levels are joined; branch-local binders live past
/// the end of `joined` and are discarded with the branch.
fn union_moved_bits(joined: &mut [bool], branch: &[bool]) {
    for (dst, src) in joined.iter_mut().zip(branch.iter()) {
        *dst |= *src;
    }
}

/// Compile the arms for one constructor of the outer match. All arms in the
/// group have the same outer constructor; their subpatterns form a matrix over
/// that constructor's fields.
fn compile_ctor_group(
    globals: &Globals,
    ctx: &Ctx,
    target: &CtorTarget<'_>,
    group: GroupArms<'_, '_>,
    motive_v: Option<&V>,
    expected: Option<&V>,
    span: Span,
) -> Result<(RcTm, Option<V>, Vec<bool>)> {
    let ctor = target.ctor;
    let refinement = target.refinement;
    let names: Vec<String> = (0..ctor.num_fields).map(|j| format!("_f{}", j)).collect();
    let mut branch = refine_branch(globals, ctx, refinement, &names)?;
    let inner = ctx.level();
    let columns: Vec<MatchColumn> = (0..ctor.num_fields)
        .map(|j| {
            let value = match &refinement.field_solutions[j] {
                Some(solution) => solution.clone(),
                None => vvar(inner + j),
            };
            MatchColumn {
                ty: branch.ctx.locals[inner + j].1.clone(),
                value,
            }
        })
        .collect();
    let mut rows = Vec::with_capacity(group.arms.len());
    for arm in group.arms {
        let Pattern::Ctor(_, subpats, _) = &arm.pattern else {
            return Err(Error::new("internal: expected a constructor pattern"));
        };
        rows.push(MatchRow {
            pats: subpats.clone(),
            arm,
            bindings: Vec::new(),
        });
    }
    if let Some(fallback) = group.fallback {
        rows.push(MatchRow {
            pats: vec![Pattern::Wild(fallback.span); ctor.num_fields],
            arm: fallback,
            bindings: Vec::new(),
        });
    }

    let expected_ty = match (motive_v, expected) {
        (Some(motive), Some(_)) => {
            let mut field_vals = Vec::with_capacity(ctor.num_fields);
            for (j, solution) in refinement.field_solutions.iter().enumerate() {
                match solution {
                    Some(solution) => field_vals.push(solution.clone()),
                    None => field_vals.push(vvar(inner + j)),
                }
            }
            let mut args = target.params.to_vec();
            args.extend(field_vals);
            let ctor_v = vctor(target.enum_name.to_string(), target.idx, args);
            let ty = vapp(globals, motive.clone(), ctor_v);
            Some(check::apply_solutions(
                globals,
                branch.ctx.level(),
                &branch.vars,
                &branch.solutions,
                &ty,
            ))
        }
        (None, None) => None,
        _ => return Err(Error::new("internal: inconsistent match expectation")),
    };

    let (body, body_ty) = elab_matrix(
        globals,
        &mut branch.ctx,
        &columns,
        &rows,
        expected_ty.as_ref(),
        span,
    )?;
    let level = branch.ctx.level();
    let body = substitute_field_solutions(
        globals,
        level,
        ctor.num_fields,
        &refinement.field_solutions,
        body,
    );
    Ok((
        body,
        if expected.is_none() {
            Some(body_ty)
        } else {
            None
        },
        branch.ctx.moved,
    ))
}

/// Compile a pattern matrix into nested core matches.
///
/// A column is a known value: usually a local variable, but index refinement
/// can make it a constructor application. Matching a constructor column refines
/// the context exactly like the outer match, then recursively compiles the
/// field matrix in the refined branch. A column whose patterns are all
/// variables or wildcards is dropped and its bindings are remembered for the
/// selected row.
fn elab_matrix<'a>(
    globals: &Globals,
    ctx: &mut Ctx,
    columns: &[MatchColumn],
    rows: &[MatchRow<'a>],
    expected: Option<&V>,
    span: Span,
) -> Result<(RcTm, V)> {
    if columns.is_empty() {
        let row = rows.first().ok_or_else(|| {
            Error::at(
                span,
                "conditional is not exhaustive: some nested pattern is not covered; add an `else` branch",
            )
        })?;
        return elab_row_body(globals, ctx, row, expected);
    }

    let column = &columns[0];
    let col_ty = force(globals, column.ty.clone());
    let mut rows: Vec<MatchRow<'a>> = rows.to_vec();
    normalize_pattern_column(globals, &col_ty, &mut rows)?;
    validate_anon_rows_boot(globals, ctx, &col_ty, &rows)?;

    if rows
        .iter()
        .all(|row| matches!(row.pats[0], Pattern::Var(..) | Pattern::Wild(..)))
    {
        let value = column.value.clone();
        let mut dropped = Vec::with_capacity(rows.len());
        for mut row in rows {
            if let Pattern::Var(name, _) = &row.pats[0] {
                row.bindings
                    .push((name.clone(), column.ty.clone(), value.clone()));
            }
            row.pats.remove(0);
            dropped.push(row);
        }
        return elab_matrix(globals, ctx, &columns[1..], &dropped, expected, span);
    }

    // A tuple column specializes into one column per component. Tuple
    // patterns are irrefutable on their own; nested patterns are matched by
    // the recursion.
    if let Val::TupTy(tys) = &*col_ty {
        let arity = tys.len();
        let mut new_columns = Vec::with_capacity(arity + columns.len() - 1);
        for (j, ty) in tys.iter().enumerate() {
            new_columns.push(MatchColumn {
                ty: ty.clone(),
                value: vproj(globals, column.value.clone(), j),
            });
        }
        new_columns.extend(columns[1..].iter().cloned());

        let mut new_rows = Vec::new();
        for row in rows {
            match &row.pats[0] {
                Pattern::Tup(subpats, pat_span) => {
                    if subpats.len() != arity {
                        return Err(Error::at(
                            *pat_span,
                            format!(
                                "tuple pattern has {} component(s), but the value has {}",
                                subpats.len(),
                                arity
                            ),
                        ));
                    }
                    let mut pats = subpats.clone();
                    pats.extend_from_slice(&row.pats[1..]);
                    new_rows.push(MatchRow {
                        pats,
                        arm: row.arm,
                        bindings: row.bindings,
                    });
                }
                Pattern::Var(name, _) => {
                    let mut pats = vec![Pattern::Wild(row.pats[0].span()); arity];
                    pats.extend_from_slice(&row.pats[1..]);
                    let mut bindings = row.bindings;
                    bindings.push((name.clone(), column.ty.clone(), column.value.clone()));
                    new_rows.push(MatchRow {
                        pats,
                        arm: row.arm,
                        bindings,
                    });
                }
                Pattern::Wild(_) => {
                    let mut pats = vec![Pattern::Wild(row.pats[0].span()); arity];
                    pats.extend_from_slice(&row.pats[1..]);
                    new_rows.push(MatchRow {
                        pats,
                        arm: row.arm,
                        bindings: row.bindings,
                    });
                }
                Pattern::Ctor(_, _, pat_span) => {
                    return Err(Error::at(
                        *pat_span,
                        "a constructor pattern requires an enum value",
                    ));
                }
            }
        }
        if new_rows.is_empty() {
            return Err(Error::at(
                span,
                "conditional is not exhaustive: some nested pattern is not covered; add an `else` branch",
            ));
        }
        return elab_matrix(globals, ctx, &new_columns, &new_rows, expected, span);
    }

    // An index solution can make a field's value a known constructor. In that
    // case there is nothing to match: decompose the value directly and check
    // each pattern against it.
    if let Val::Ctor(_, ctor_index, args) = &*force(globals, column.value.clone()) {
        let (enum_name, params) = match &*col_ty {
            Val::Ind(name, args) => (name.clone(), args.clone()),
            _ => {
                return Err(Error::at(
                    span,
                    "a constructor pattern requires an enum value",
                ));
            }
        };
        let info = globals
            .get_enum(&enum_name)
            .ok_or_else(|| Error::new(format!("unknown enum `{}`", enum_name)))?
            .clone();
        let ctor = info
            .ctors
            .get(*ctor_index)
            .ok_or_else(|| Error::new("internal: invalid constructor index"))?;
        if args.len() != ctor.num_params + ctor.num_fields {
            return Err(Error::new("internal: constructor argument mismatch"));
        }
        let fields = &args[ctor.num_params..];
        let field_tys = ctor_field_types(globals, ctor, &params, fields)?;
        let mut new_columns = Vec::with_capacity(ctor.num_fields + columns.len() - 1);
        for (ty, value) in field_tys.into_iter().zip(fields.iter().cloned()) {
            new_columns.push(MatchColumn { ty, value });
        }
        new_columns.extend(columns[1..].iter().cloned());

        let mut new_rows = Vec::new();
        for row in rows {
            match &row.pats[0] {
                Pattern::Ctor(name, subpats, _)
                    if name == &ctor.name || (name == "_" && subpats.len() == ctor.num_fields) =>
                {
                    let mut pats = subpats.clone();
                    pats.extend_from_slice(&row.pats[1..]);
                    new_rows.push(MatchRow {
                        pats,
                        arm: row.arm,
                        bindings: row.bindings,
                    });
                }
                Pattern::Ctor(..) => {}
                Pattern::Tup(_, pat_span) => {
                    return Err(Error::at(
                        *pat_span,
                        "a tuple pattern requires a tuple value",
                    ));
                }
                Pattern::Var(name, _) => {
                    let mut pats = vec![Pattern::Wild(row.pats[0].span()); ctor.num_fields];
                    pats.extend_from_slice(&row.pats[1..]);
                    let mut bindings = row.bindings;
                    bindings.push((name.clone(), column.ty.clone(), column.value.clone()));
                    new_rows.push(MatchRow {
                        pats,
                        arm: row.arm,
                        bindings,
                    });
                }
                Pattern::Wild(_) => {
                    let mut pats = vec![Pattern::Wild(row.pats[0].span()); ctor.num_fields];
                    pats.extend_from_slice(&row.pats[1..]);
                    new_rows.push(MatchRow {
                        pats,
                        arm: row.arm,
                        bindings: row.bindings,
                    });
                }
            }
        }
        if new_rows.is_empty() {
            return Err(non_exhaustive_ctor(span, &ctor.name));
        }
        return elab_matrix(globals, ctx, &new_columns, &new_rows, expected, span);
    }

    let (enum_name, params) = match &*col_ty {
        Val::Ind(name, args) => (name.clone(), args.clone()),
        _ => {
            return Err(Error::at(
                span,
                "a constructor pattern requires an enum value",
            ));
        }
    };
    let info = globals
        .get_enum(&enum_name)
        .ok_or_else(|| Error::new(format!("unknown enum `{}`", enum_name)))?
        .clone();
    let refinements: Vec<check::CtorRefinement> = info
        .ctors
        .iter()
        .map(|ctor| check::refine_ctor(globals, ctx, ctor, &params, &col_ty))
        .collect::<Result<_>>()?;
    let column_tm = quote(globals, ctx.level(), &column.value);
    let column_value = column.value.clone();
    let mut joined_moved = ctx.moved.clone();

    let (motive, motive_v, mut bodies) = match expected {
        Some(exp) => {
            let motive = build_motive(globals, ctx, &column_tm, &col_ty, exp);
            let motive_v = eval(globals, &ctx.env, &motive);
            let mut bodies: Vec<Option<RcTm>> = vec![None; info.ctors.len()];
            for (idx, ctor) in info.ctors.iter().enumerate() {
                if !refinements[idx].possible {
                    continue;
                }
                let target = CtorTarget {
                    enum_name: &enum_name,
                    params: &params,
                    idx,
                    ctor,
                    refinement: &refinements[idx],
                };
                let (mut branch, branch_columns, branch_rows, ctor_v) =
                    specialize_ctor(globals, ctx, &target, columns, &rows)?;
                if branch_rows.is_empty() {
                    return Err(non_exhaustive_ctor(span, &ctor.name));
                }
                let branch_ty = vapp(globals, motive_v.clone(), ctor_v);
                let branch_ty = check::apply_solutions(
                    globals,
                    branch.ctx.level(),
                    &branch.vars,
                    &branch.solutions,
                    &branch_ty,
                );
                let (body, _) = elab_matrix(
                    globals,
                    &mut branch.ctx,
                    &branch_columns,
                    &branch_rows,
                    Some(&branch_ty),
                    span,
                )?;
                union_moved_bits(&mut joined_moved, &branch.ctx.moved);
                let body = substitute_field_solutions(
                    globals,
                    branch.ctx.level(),
                    ctor.num_fields,
                    &refinements[idx].field_solutions,
                    body,
                );
                bodies[idx] = Some(body);
            }
            (motive, motive_v, bodies)
        }
        None => {
            let mut inferred: Option<V> = None;
            let mut bodies: Vec<Option<RcTm>> = vec![None; info.ctors.len()];
            for (idx, ctor) in info.ctors.iter().enumerate() {
                if !refinements[idx].possible {
                    continue;
                }
                let target = CtorTarget {
                    enum_name: &enum_name,
                    params: &params,
                    idx,
                    ctor,
                    refinement: &refinements[idx],
                };
                let (mut branch, branch_columns, branch_rows, _) =
                    specialize_ctor(globals, ctx, &target, columns, &rows)?;
                if branch_rows.is_empty() {
                    return Err(non_exhaustive_ctor(span, &ctor.name));
                }
                let (body, body_ty) = elab_matrix(
                    globals,
                    &mut branch.ctx,
                    &branch_columns,
                    &branch_rows,
                    None,
                    span,
                )?;
                union_moved_bits(&mut joined_moved, &branch.ctx.moved);
                match &inferred {
                    None => inferred = Some(body_ty),
                    Some(t) => {
                        if !conv_ty(globals, branch.ctx.level(), t, &body_ty) {
                            return Err(Error::at(
                                span,
                                "conditional arms have different result types; add an expected type",
                            ));
                        }
                    }
                }
                let body = substitute_field_solutions(
                    globals,
                    branch.ctx.level(),
                    ctor.num_fields,
                    &refinements[idx].field_solutions,
                    body,
                );
                bodies[idx] = Some(body);
            }
            let rt = inferred.ok_or_else(|| {
                Error::at(
                    span,
                    "cannot infer the result type of a conditional with no reachable branches; add an expected type",
                )
            })?;
            let dom = quote(globals, ctx.level(), &col_ty);
            let body = quote(globals, ctx.level() + 1, &rt);
            let motive = lam("_", dom, body);
            let motive_v = eval(globals, &ctx.env, &motive);
            (motive, motive_v, bodies)
        }
    };
    ctx.moved = joined_moved;

    let mut branches = Vec::with_capacity(info.ctors.len());
    for (idx, ctor) in info.ctors.iter().enumerate() {
        if !refinements[idx].possible {
            branches.push(Branch {
                ctor: ctor.name.clone(),
                binders: ctor.num_fields,
                body: rc(Tm::Prop),
                impossible: true,
            });
            continue;
        }
        let body = bodies[idx]
            .take()
            .ok_or_else(|| Error::new("internal: reachable constructor has no body"))?;
        branches.push(Branch {
            ctor: ctor.name.clone(),
            binders: ctor.num_fields,
            body,
            impossible: false,
        });
    }

    let tm = rc(Tm::Match {
        motive,
        scrut: column_tm,
        branches,
    });
    Ok((tm, vapp(globals, motive_v, column_value)))
}

/// Specialize a matrix by one constructor of its first column. Returns the
/// refined branch context, the new columns, the surviving rows, and the
/// constructor value used by the branch motive.
fn specialize_ctor<'a>(
    globals: &Globals,
    ctx: &Ctx,
    target: &CtorTarget<'_>,
    columns: &[MatchColumn],
    rows: &[MatchRow<'a>],
) -> Result<(BranchCtx, Vec<MatchColumn>, Vec<MatchRow<'a>>, V)> {
    let ctor = target.ctor;
    let refinement = target.refinement;
    let names: Vec<String> = (0..ctor.num_fields).map(|j| format!("_f{}", j)).collect();
    let branch = refine_branch(globals, ctx, refinement, &names)?;
    let inner = ctx.level();
    let level = branch.ctx.level();

    let mut field_vals = Vec::with_capacity(ctor.num_fields);
    for (j, solution) in refinement.field_solutions.iter().enumerate() {
        match solution {
            Some(solution) => field_vals.push(solution.clone()),
            None => field_vals.push(vvar(inner + j)),
        }
    }
    let mut args = target.params.to_vec();
    args.extend(field_vals);
    let ctor_v = vctor(target.enum_name.to_string(), target.idx, args);

    let mut new_columns = Vec::with_capacity(ctor.num_fields + columns.len() - 1);
    for j in 0..ctor.num_fields {
        let value = match &refinement.field_solutions[j] {
            Some(solution) => solution.clone(),
            None => vvar(inner + j),
        };
        new_columns.push(MatchColumn {
            ty: branch.ctx.locals[inner + j].1.clone(),
            value,
        });
    }
    for column in &columns[1..] {
        let ty =
            check::apply_solutions(globals, level, &branch.vars, &branch.solutions, &column.ty);
        let value = check::apply_solutions(
            globals,
            level,
            &branch.vars,
            &branch.solutions,
            &column.value,
        );
        new_columns.push(MatchColumn { ty, value });
    }

    let refined_column_ty = check::apply_solutions(
        globals,
        level,
        &branch.vars,
        &branch.solutions,
        &columns[0].ty,
    );
    let refined_column_value = check::apply_solutions(
        globals,
        level,
        &branch.vars,
        &branch.solutions,
        &columns[0].value,
    );
    let mut new_rows = Vec::new();
    for row in rows {
        match &row.pats[0] {
            Pattern::Ctor(name, subpats, _)
                if name == &ctor.name || (name == "_" && subpats.len() == ctor.num_fields) =>
            {
                let mut pats = subpats.clone();
                pats.extend_from_slice(&row.pats[1..]);
                new_rows.push(MatchRow {
                    pats,
                    arm: row.arm,
                    bindings: row.bindings.clone(),
                });
            }
            Pattern::Ctor(..) => {}
            Pattern::Tup(_, pat_span) => {
                return Err(Error::at(
                    *pat_span,
                    "a tuple pattern requires a tuple value",
                ));
            }
            Pattern::Var(name, _) => {
                let mut pats = vec![Pattern::Wild(row.pats[0].span()); ctor.num_fields];
                pats.extend_from_slice(&row.pats[1..]);
                let mut bindings = row.bindings.clone();
                bindings.push((
                    name.clone(),
                    refined_column_ty.clone(),
                    refined_column_value.clone(),
                ));
                new_rows.push(MatchRow {
                    pats,
                    arm: row.arm,
                    bindings,
                });
            }
            Pattern::Wild(_) => {
                let mut pats = vec![Pattern::Wild(row.pats[0].span()); ctor.num_fields];
                pats.extend_from_slice(&row.pats[1..]);
                new_rows.push(MatchRow {
                    pats,
                    arm: row.arm,
                    bindings: row.bindings.clone(),
                });
            }
        }
    }

    Ok((branch, new_columns, new_rows, ctor_v))
}

/// Recover the field types of a constructor applied to concrete parameters.
fn ctor_field_types(
    globals: &Globals,
    ctor: &CtorInfo,
    params: &[V],
    fields: &[V],
) -> Result<Vec<V>> {
    if fields.len() != ctor.num_fields {
        return Err(Error::new("internal: constructor field mismatch"));
    }
    let mut ty = eval(globals, &Vec::new(), &ctor.ty);
    for param in params {
        ty = apply_pi(globals, ty, param.clone())
            .ok_or_else(|| Error::new("match: constructor parameter mismatch"))?;
    }
    let mut out = Vec::with_capacity(fields.len());
    for field in fields {
        let forced = force(globals, ty);
        let (dom, closure) = match &*forced {
            Val::Pi(dom, closure, _) => (dom.clone(), closure.clone()),
            _ => return Err(Error::new("match: constructor field mismatch")),
        };
        out.push(dom);
        ty = eval_closure(globals, &closure, field.clone());
    }
    Ok(out)
}

/// Treat a bare identifier that names a nullary constructor as a constructor
/// pattern, and validate constructor names and arities for this column.
fn normalize_pattern_column(
    globals: &Globals,
    col_ty: &V,
    rows: &mut [MatchRow<'_>],
) -> Result<()> {
    let info = match &**col_ty {
        Val::Ind(name, _) => Some(
            globals
                .get_enum(name)
                .ok_or_else(|| Error::new(format!("unknown enum `{}`", name)))?
                .clone(),
        ),
        _ => None,
    };
    for row in rows {
        if let Pattern::Var(name, span) = &row.pats[0]
            && let Some(info) = &info
            && info
                .ctors
                .iter()
                .any(|ctor| ctor.name == *name && ctor.num_fields == 0)
        {
            row.pats[0] = Pattern::Ctor(name.clone(), Vec::new(), *span);
        }
        if let Pattern::Ctor(name, subpats, span) = &row.pats[0] {
            let Some(info) = &info else {
                return Err(Error::at(
                    *span,
                    "a constructor pattern requires an enum value",
                ));
            };
            if name != "_" {
                let ctor = info
                    .ctors
                    .iter()
                    .find(|ctor| ctor.name == *name)
                    .ok_or_else(|| {
                        Error::at(
                            *span,
                            format!("`{}` is not a constructor of `{}`", name, info.name),
                        )
                    })?;
                if subpats.len() != ctor.num_fields {
                    return Err(Error::at(
                        *span,
                        format!(
                            "constructor `{}` has {} field(s), but the pattern binds {}",
                            name,
                            ctor.num_fields,
                            subpats.len()
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn elab_row_body<'a>(
    globals: &Globals,
    ctx: &mut Ctx,
    row: &MatchRow<'a>,
    expected: Option<&V>,
) -> Result<(RcTm, V)> {
    let mut body_ctx = ctx.clone();
    for (name, ty, value) in &row.bindings {
        let level = body_ctx.level();
        body_ctx.push(name.clone(), ty.clone());
        // During elaboration the alias must be definitionally equal to the
        // value it will be replaced with after the body is checked.
        body_ctx.env[level] = value.clone();
    }
    let (body, body_ty) = match expected {
        Some(exp) => (
            elab_check(globals, &mut body_ctx, &row.arm.body, exp)?,
            exp.clone(),
        ),
        None => elab_infer(globals, &mut body_ctx, &row.arm.body)?,
    };
    union_moved_bits(&mut ctx.moved, &body_ctx.moved);
    let body = strip_bindings(globals, body_ctx.level(), &row.bindings, body);
    let body_ty = if expected.is_some() {
        body_ty
    } else {
        let ty_tm = quote(globals, body_ctx.level(), &body_ty);
        let ty_tm = strip_bindings(globals, body_ctx.level(), &row.bindings, ty_tm);
        let env: Env = (0..ctx.level()).map(vvar).collect();
        eval(globals, &env, &ty_tm)
    };
    Ok((body, body_ty))
}

/// Beta-reduce the variables introduced for irrefutable patterns. Aliases are
/// removed from innermost to outermost; each replacement is quoted in the
/// context that remains after the inner aliases are gone.
fn strip_bindings(
    globals: &Globals,
    mut level: usize,
    bindings: &[(String, V, V)],
    mut tm: RcTm,
) -> RcTm {
    for (_, _, value) in bindings.iter().rev() {
        level -= 1;
        let replacement = quote(globals, level, value);
        tm = instantiate(&tm, &replacement);
    }
    tm
}

/// Beta-reduce one binder: `tm` lives in `Gamma, x` and `arg` in `Gamma`.
fn instantiate(tm: &RcTm, arg: &RcTm) -> RcTm {
    let arg = shift(arg, 1, 0);
    let tm = crate::core::subst(tm, 0, &arg);
    shift(&tm, -1, 0)
}

fn non_exhaustive_ctor(span: Span, ctor: &str) -> Error {
    Error::at(
        span,
        format!(
            "conditional is not exhaustive: missing constructor `{}`; add an `else` branch",
            ctor
        ),
    )
}

/// Replace the branch-local variables of fields that the index refinement
/// solved, so the checked body mentions the same values used to build the
/// constructor in the motive. Runs a few passes to resolve solution chains.
fn substitute_field_solutions(
    globals: &Globals,
    level: usize,
    num_fields: usize,
    solutions: &[Option<V>],
    body: RcTm,
) -> RcTm {
    let mut body = body;
    if solutions.iter().all(|s| s.is_none()) {
        return body;
    }
    for _ in 0..=num_fields {
        for (j, solution) in solutions.iter().enumerate() {
            if let Some(solution) = solution {
                let index = num_fields - 1 - j;
                let replacement = quote(globals, level, solution);
                body = crate::core::subst(&body, index, &replacement);
            }
        }
    }
    body
}

fn build_motive(globals: &Globals, ctx: &Ctx, scrut_tm: &RcTm, scrut_ty: &V, expected: &V) -> RcTm {
    let level = ctx.level();
    let dom = quote(globals, level, scrut_ty);
    let target = shift(scrut_tm, 1, 0);
    let body = abstract_term(&target, &var(0), &quote(globals, level + 1, expected));
    lam("_", dom, body)
}

struct EqMatchData {
    proof: RcTm,
    ty: V,
    lhs: V,
    rhs: V,
}

fn elab_eq_match(
    globals: &Globals,
    ctx: &mut Ctx,
    eq: EqMatchData,
    arms: &[Arm],
    expected: Option<&V>,
    span: Span,
) -> Result<(RcTm, V)> {
    let EqMatchData {
        proof,
        ty: eq_ty,
        lhs: eq_lhs,
        rhs: eq_rhs,
    } = eq;
    if arms.len() != 1 {
        return Err(Error::at(
            span,
            "a match on an equality proof takes one arm",
        ));
    }
    match &arms[0].pattern {
        Pattern::Var(name, _) if name == "Refl" => {}
        Pattern::Wild(_) => {}
        _ => {
            return Err(Error::at(
                arms[0].span,
                "a match on an equality proof must use the pattern `Refl`",
            ));
        }
    }
    let ty_tm = quote(globals, ctx.level(), &eq_ty);
    let motive = match expected {
        Some(exp) => abstract_rhs(globals, ctx, &ty_tm, &eq_rhs, exp),
        None => {
            let (_, body_ty) = elab_infer(globals, ctx, &arms[0].body)?;
            let body_tm = quote(globals, ctx.level(), &body_ty);
            lam("_", ty_tm.clone(), body_tm)
        }
    };
    let motive_v = eval(globals, &ctx.env, &motive);
    let refl_expected = vapp(globals, motive_v.clone(), eq_lhs.clone());
    let refl_case = elab_check(globals, ctx, &arms[0].body, &refl_expected)?;
    let result = vapp(globals, motive_v, eq_rhs.clone());
    let tm = rc(Tm::J {
        ty: ty_tm,
        lhs: quote(globals, ctx.level(), &eq_lhs),
        rhs: quote(globals, ctx.level(), &eq_rhs),
        proof,
        motive,
        refl_case,
    });
    Ok((tm, result))
}

/// Build the motive for equality elimination: `fun (_: ty) => result`, with
/// occurrences of the right-hand side abstracted to the fresh variable.
fn abstract_rhs(globals: &Globals, ctx: &Ctx, ty_tm: &RcTm, rhs: &V, result: &V) -> RcTm {
    let level = ctx.level();
    let target = quote(globals, level + 1, rhs);
    let body = abstract_term(&target, &var(0), &quote(globals, level + 1, result));
    lam("_", ty_tm.clone(), body)
}

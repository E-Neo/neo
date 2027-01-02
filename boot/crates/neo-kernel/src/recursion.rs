use std::collections::{HashMap, HashSet};

use crate::check::{self, Ctx};
use crate::core::{
    Branch, PrimLit, PrimOp, RcTm, Tm, app, ctor, eq, extern_call, ind, io, io_bind, io_pure, lam,
    pi_with, prim_op, proj, rc, tup, tup_ty,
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

#[derive(Clone)]
struct Entry {
    rels: Rels,
    /// True when control flow has proved this machine word is non-zero.
    nonzero: bool,
}

type Env = Vec<Entry>;

fn unknown(arity: usize) -> Rels {
    vec![Rel::Unknown; arity]
}

fn fresh(arity: usize) -> Entry {
    Entry {
        rels: unknown(arity),
        nonzero: false,
    }
}

struct Member {
    name: String,
    arity: usize,
    body: RcTm,
}

/// Check that a definition is structurally recursive and that its recursive
/// name never escapes as a value.
pub fn check_def(globals: &Globals, name: &str, body: &RcTm) -> Result<()> {
    let arity = globals
        .get_fn_num_params(name)
        .ok_or_else(|| Error::new(format!("unknown function `{}`", name)))?;
    let body = inline_lets(body);
    check_group(&[Member {
        name: name.to_string(),
        arity,
        body,
    }])
}

/// Re-check every committed definition in the program. Definitions are grouped
/// by strongly connected component so mutual recursion is checked too.
pub fn check_program(globals: &Globals) -> Result<()> {
    check::check_enums(globals)?;

    let mut names = globals.fn_names();
    names.sort();
    let mut members = Vec::new();
    for name in &names {
        let Some(body) = globals.get_fn_body(name) else {
            continue;
        };
        let arity = globals
            .get_fn_num_params(name)
            .ok_or_else(|| Error::new(format!("unknown function `{}`", name)))?;
        members.push(Member {
            name: name.clone(),
            arity,
            body: inline_lets(body),
        });
    }

    check_sccs(&members)?;

    for member in &members {
        let sealed = globals.sealed(&[&member.name]);
        let ty = sealed
            .get_ty(&member.name)
            .ok_or_else(|| Error::new(format!("unknown type for `{}`", member.name)))?;
        let mut type_ctx = Ctx::new();
        check::infer_sort(&sealed, &mut type_ctx, ty).map_err(|e| {
            Error::new(format!(
                "kernel rejected the type of `{}`: {}",
                member.name, e.message
            ))
        })?;
        let ty_v = eval(&sealed, &Vec::new(), ty);
        let mut ctx = Ctx::new();
        check::check(&sealed, &mut ctx, &member.body, &ty_v)
            .map_err(|e| Error::new(format!("kernel rejected `{}`: {}", member.name, e.message)))?;
    }
    Ok(())
}

fn check_sccs(members: &[Member]) -> Result<()> {
    if members.is_empty() {
        return Ok(());
    }
    let mut by_name: HashMap<&str, usize> = HashMap::new();
    for (i, m) in members.iter().enumerate() {
        by_name.insert(&m.name, i);
    }
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); members.len()];
    for (i, m) in members.iter().enumerate() {
        let mut direct = HashSet::new();
        collect_direct_callees(&m.body, &by_name, &mut direct);
        let mut v: Vec<usize> = direct.into_iter().collect();
        v.sort_unstable();
        edges[i] = v;
    }
    let mut failures = Vec::new();
    for component in tarjan_sccs(members.len(), &edges) {
        let group: Vec<Member> = component
            .iter()
            .map(|&i| Member {
                name: members[i].name.clone(),
                arity: members[i].arity,
                body: members[i].body.clone(),
            })
            .collect();
        // Members in a singleton SCC with no self-edge need no termination
        // check: there is no recursive call to restrict.
        if group.len() == 1 {
            let idx = component[0];
            if !edges[idx].contains(&idx) {
                continue;
            }
        }
        if let Err(e) = check_group(&group) {
            failures.push(format!("{}: {}", group[0].name, e.message));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(Error::new(format!(
            "recursive group checks failed: {}",
            failures.join("; ")
        )))
    }
}

fn tarjan_sccs(n: usize, edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    struct State<'a> {
        edges: &'a [Vec<usize>],
        next: usize,
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        stack: Vec<usize>,
        on_stack: Vec<bool>,
        out: Vec<Vec<usize>>,
    }
    fn visit(v: usize, s: &mut State<'_>) {
        s.index[v] = Some(s.next);
        s.low[v] = s.next;
        s.next += 1;
        s.stack.push(v);
        s.on_stack[v] = true;
        let outgoing = s.edges[v].clone();
        for w in outgoing {
            if s.index[w].is_none() {
                visit(w, s);
                s.low[v] = s.low[v].min(s.low[w]);
            } else if s.on_stack[w] {
                s.low[v] = s.low[v].min(s.index[w].unwrap());
            }
        }
        if s.low[v] == s.index[v].unwrap() {
            let mut comp = Vec::new();
            loop {
                let w = s.stack.pop().unwrap();
                s.on_stack[w] = false;
                comp.push(w);
                if w == v {
                    break;
                }
            }
            s.out.push(comp);
        }
    }
    let mut s = State {
        edges,
        next: 0,
        index: vec![None; n],
        low: vec![0; n],
        stack: Vec::new(),
        on_stack: vec![false; n],
        out: Vec::new(),
    };
    for v in 0..n {
        if s.index[v].is_none() {
            visit(v, &mut s);
        }
    }
    s.out
}

fn collect_direct_callees(tm: &RcTm, by_name: &HashMap<&str, usize>, out: &mut HashSet<usize>) {
    match &**tm {
        Tm::App(..) => {
            let (head, args) = spine(tm);
            if let Tm::Const(n) = &**head
                && let Some(&idx) = by_name.get(n.as_str())
            {
                out.insert(idx);
            } else {
                collect_direct_callees(head, by_name, out);
            }
            for arg in args {
                collect_direct_callees(arg, by_name, out);
            }
        }
        Tm::Const(n) => {
            if let Some(&idx) = by_name.get(n.as_str()) {
                out.insert(idx);
            }
        }
        Tm::VecLit(items) | Tm::TupTy(items) | Tm::Tup(items) => {
            for item in items {
                collect_direct_callees(item, by_name, out);
            }
        }
        Tm::PrimOp(_, args) | Tm::Ind(_, args) | Tm::Ctor(_, _, args) => {
            for arg in args {
                collect_direct_callees(arg, by_name, out);
            }
        }
        Tm::Lam { dom, body, .. } => {
            collect_direct_callees(dom, by_name, out);
            collect_direct_callees(body, by_name, out);
        }
        Tm::Pi { dom, cod, .. } => {
            collect_direct_callees(dom, by_name, out);
            collect_direct_callees(cod, by_name, out);
        }
        Tm::Io(t) | Tm::IoPure(t) | Tm::Proj(t, _) | Tm::Refl(t) => {
            collect_direct_callees(t, by_name, out);
        }
        Tm::IoBind { m, k } => {
            collect_direct_callees(m, by_name, out);
            collect_direct_callees(k, by_name, out);
        }
        Tm::Extern { args, .. } => {
            for arg in args {
                collect_direct_callees(arg, by_name, out);
            }
        }
        Tm::Match {
            motive,
            scrut,
            branches,
        } => {
            collect_direct_callees(motive, by_name, out);
            collect_direct_callees(scrut, by_name, out);
            for branch in branches {
                collect_direct_callees(&branch.body, by_name, out);
            }
        }
        Tm::Eq(a, b, c) => {
            collect_direct_callees(a, by_name, out);
            collect_direct_callees(b, by_name, out);
            collect_direct_callees(c, by_name, out);
        }
        Tm::J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            collect_direct_callees(ty, by_name, out);
            collect_direct_callees(lhs, by_name, out);
            collect_direct_callees(rhs, by_name, out);
            collect_direct_callees(proof, by_name, out);
            collect_direct_callees(motive, by_name, out);
            collect_direct_callees(refl_case, by_name, out);
        }
        Tm::Var(_) | Tm::Type(_) | Tm::Prop | Tm::PrimTy(_) | Tm::PrimLit(_) | Tm::NatLit(_) => {}
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EdgeRel {
    Equal,
    Less,
    Unknown,
}

struct Edge {
    caller: usize,
    callee: usize,
    rels: Vec<EdgeRel>,
}

fn check_group(members: &[Member]) -> Result<()> {
    let mut arities: HashMap<&str, usize> = HashMap::new();
    let mut indices: HashMap<&str, usize> = HashMap::new();
    for (i, m) in members.iter().enumerate() {
        arities.insert(&m.name, m.arity);
        indices.insert(&m.name, i);
    }
    for m in members {
        check_occurrences(&m.name, &arities, &m.body)?;
    }

    let mut edges: Vec<Edge> = Vec::new();
    for (caller, m) in members.iter().enumerate() {
        let (doms, inner) = peel_lams(&m.body, m.arity)?;
        for (k, dom) in doms.iter().enumerate() {
            let env: Env = (0..k).map(|_| fresh(m.arity)).collect();
            check_calls(&indices, caller, m.arity, dom, &env, &mut edges)?;
        }
        let mut env: Env = (0..m.arity).map(|_| fresh(m.arity)).collect();
        for (idx, entry) in env.iter_mut().enumerate() {
            let k = m.arity - 1 - idx;
            entry.rels[k] = Rel::Equal;
        }
        check_calls(&indices, caller, m.arity, inner, &env, &mut edges)?;
    }
    if edges.is_empty() {
        return Ok(());
    }

    let mut max_arity = 0;
    for m in members {
        max_arity = max_arity.max(m.arity);
    }
    let mut found = false;
    for k in 0..max_arity {
        if members.iter().any(|m| m.arity <= k) {
            continue;
        }
        let mut valid = true;
        for edge in &edges {
            match edge.rels.get(k).copied().unwrap_or(EdgeRel::Unknown) {
                EdgeRel::Unknown => {
                    valid = false;
                    break;
                }
                EdgeRel::Equal | EdgeRel::Less => {}
            }
        }
        if !valid {
            continue;
        }
        // The non-decreasing (equal) call edges must be acyclic, so every
        // cycle in the group contains a strict decrease at position `k`.
        let n = members.len();
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for edge in &edges {
            if edge.rels.get(k).copied() == Some(EdgeRel::Equal) {
                adj[edge.caller].push(edge.callee);
            }
        }
        let mut state = vec![0u8; n];
        let mut stack: Vec<usize> = Vec::new();
        fn cycle(
            v: usize,
            adj: &[Vec<usize>],
            state: &mut [u8],
            stack: &mut Vec<usize>,
        ) -> Option<Vec<usize>> {
            state[v] = 1;
            stack.push(v);
            for &w in &adj[v] {
                if state[w] == 1 {
                    let pos = stack.iter().position(|&x| x == w).unwrap_or(0);
                    let mut path = stack[pos..].to_vec();
                    path.push(w);
                    return Some(path);
                }
                if state[w] == 0
                    && let Some(p) = cycle(w, adj, state, stack)
                {
                    return Some(p);
                }
            }
            stack.pop();
            state[v] = 2;
            None
        }
        let mut cycle_path = None;
        for v in 0..n {
            if state[v] == 0
                && let Some(p) = cycle(v, &adj, &mut state, &mut stack)
            {
                cycle_path = Some(p);
                break;
            }
        }
        if cycle_path.is_some() {
            valid = false;
        }
        if valid {
            found = true;
            break;
        }
    }
    if !found {
        return Err(Error::new(
            "recursive calls do not decrease a single consistent parameter position",
        ));
    }
    Ok(())
}

/// Beta-reduce single-use `let`/block bindings for checking.
fn inline_lets(tm: &RcTm) -> RcTm {
    match &**tm {
        Tm::VecLit(items) => rc(Tm::VecLit(items.iter().map(inline_lets).collect())),
        Tm::App(f, a) => {
            let f = inline_lets(f);
            let a = inline_lets(a);
            if let Tm::Lam { body, .. } = &*f
                && count_var(body, 0, 0) == 1
            {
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
        Tm::Var(_)
        | Tm::Const(_)
        | Tm::Type(_)
        | Tm::Prop
        | Tm::PrimTy(_)
        | Tm::PrimLit(_)
        | Tm::NatLit(_) => tm.clone(),
        Tm::PrimOp(op, args) => prim_op(*op, args.iter().map(inline_lets).collect()),
    }
}

fn count_var(tm: &RcTm, index: usize, depth: usize) -> usize {
    match &**tm {
        Tm::Var(i) if *i == index + depth => 1,
        Tm::Var(_)
        | Tm::Const(_)
        | Tm::Type(_)
        | Tm::Prop
        | Tm::PrimTy(_)
        | Tm::PrimLit(_)
        | Tm::NatLit(_) => 0,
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

fn check_occurrences(_caller: &str, arities: &HashMap<&str, usize>, tm: &RcTm) -> Result<()> {
    match &**tm {
        Tm::App(..) => {
            let (head, args) = spine(tm);
            if let Tm::Const(n) = &**head
                && let Some(&arity) = arities.get(n.as_str())
            {
                if args.len() != arity {
                    return Err(Error::new(format!(
                        "recursive call to `{}` has {} argument(s), but it takes {}",
                        n,
                        args.len(),
                        arity
                    )));
                }
                for arg in args {
                    check_occurrences(_caller, arities, arg)?;
                }
                Ok(())
            } else {
                check_occurrences(_caller, arities, head)?;
                for arg in args {
                    check_occurrences(_caller, arities, arg)?;
                }
                Ok(())
            }
        }
        Tm::Const(n) if arities.contains_key(n.as_str()) => {
            if arities[n.as_str()] == 0 {
                Ok(())
            } else {
                Err(Error::new(format!(
                    "recursive function `{}` is used as a value; recursive calls must be fully applied",
                    n
                )))
            }
        }
        Tm::VecLit(items) | Tm::TupTy(items) | Tm::Tup(items) => {
            for item in items {
                check_occurrences(_caller, arities, item)?;
            }
            Ok(())
        }
        Tm::PrimOp(_, args) | Tm::Ind(_, args) | Tm::Ctor(_, _, args) => {
            for arg in args {
                check_occurrences(_caller, arities, arg)?;
            }
            Ok(())
        }
        Tm::Lam { dom, body, .. } => {
            check_occurrences(_caller, arities, dom)?;
            check_occurrences(_caller, arities, body)
        }
        Tm::Pi { dom, cod, .. } => {
            check_occurrences(_caller, arities, dom)?;
            check_occurrences(_caller, arities, cod)
        }
        Tm::Io(t) | Tm::IoPure(t) | Tm::Proj(t, _) | Tm::Refl(t) => {
            check_occurrences(_caller, arities, t)
        }
        Tm::IoBind { m, k } => {
            check_occurrences(_caller, arities, m)?;
            check_occurrences(_caller, arities, k)
        }
        Tm::Extern { args, .. } => {
            for arg in args {
                check_occurrences(_caller, arities, arg)?;
            }
            Ok(())
        }
        Tm::Match {
            motive,
            scrut,
            branches,
        } => {
            check_occurrences(_caller, arities, motive)?;
            check_occurrences(_caller, arities, scrut)?;
            for branch in branches {
                check_occurrences(_caller, arities, &branch.body)?;
            }
            Ok(())
        }
        Tm::Eq(a, b, c) => {
            check_occurrences(_caller, arities, a)?;
            check_occurrences(_caller, arities, b)?;
            check_occurrences(_caller, arities, c)
        }
        Tm::J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            check_occurrences(_caller, arities, ty)?;
            check_occurrences(_caller, arities, lhs)?;
            check_occurrences(_caller, arities, rhs)?;
            check_occurrences(_caller, arities, proof)?;
            check_occurrences(_caller, arities, motive)?;
            check_occurrences(_caller, arities, refl_case)
        }
        Tm::Var(_)
        | Tm::Const(_)
        | Tm::Type(_)
        | Tm::Prop
        | Tm::PrimTy(_)
        | Tm::PrimLit(_)
        | Tm::NatLit(_) => Ok(()),
    }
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

fn check_calls(
    indices: &HashMap<&str, usize>,
    caller: usize,
    arity: usize,
    tm: &RcTm,
    env: &Env,
    edges: &mut Vec<Edge>,
) -> Result<()> {
    match &**tm {
        Tm::App(..) => {
            let (head, args) = spine(tm);
            if let Tm::Const(n) = &**head
                && indices.contains_key(n.as_str())
            {
                record_call(indices, caller, arity, n, &args, env, edges)?;
                for arg in args {
                    check_calls(indices, caller, arity, arg, env, edges)?;
                }
                Ok(())
            } else {
                check_calls(indices, caller, arity, head, env, edges)?;
                for arg in args {
                    check_calls(indices, caller, arity, arg, env, edges)?;
                }
                Ok(())
            }
        }
        Tm::Const(n) if indices.get(n.as_str()).is_some() => {
            record_call(indices, caller, arity, n, &[], env, edges)
        }
        Tm::VecLit(items) | Tm::TupTy(items) | Tm::Tup(items) => {
            for item in items {
                check_calls(indices, caller, arity, item, env, edges)?;
            }
            Ok(())
        }
        Tm::PrimOp(_, args) | Tm::Ind(_, args) | Tm::Ctor(_, _, args) => {
            for arg in args {
                check_calls(indices, caller, arity, arg, env, edges)?;
            }
            Ok(())
        }
        Tm::Lam { dom, body, .. } => {
            check_calls(indices, caller, arity, dom, env, edges)?;
            let mut inner = env.clone();
            inner.insert(0, fresh(arity));
            check_calls(indices, caller, arity, body, &inner, edges)
        }
        Tm::Pi { dom, cod, .. } => {
            check_calls(indices, caller, arity, dom, env, edges)?;
            let mut inner = env.clone();
            inner.insert(0, fresh(arity));
            check_calls(indices, caller, arity, cod, &inner, edges)
        }
        Tm::Io(t) | Tm::IoPure(t) | Tm::Proj(t, _) | Tm::Refl(t) => {
            check_calls(indices, caller, arity, t, env, edges)
        }
        Tm::IoBind { m, k } => {
            check_calls(indices, caller, arity, m, env, edges)?;
            check_calls(indices, caller, arity, k, env, edges)
        }
        Tm::Extern { args, .. } => {
            for arg in args {
                check_calls(indices, caller, arity, arg, env, edges)?;
            }
            Ok(())
        }
        Tm::Match {
            motive,
            scrut,
            branches,
        } => {
            check_calls(indices, caller, arity, motive, env, edges)?;
            check_calls(indices, caller, arity, scrut, env, edges)?;
            let scrut_rels = size_of(scrut, env, arity);
            let fields = field_rels(&scrut_rels);
            let guard = comparison_zero_var(scrut);
            for branch in branches {
                let mut inner = env.clone();
                for _ in 0..branch.binders {
                    inner.insert(
                        0,
                        Entry {
                            rels: fields.clone(),
                            nonzero: false,
                        },
                    );
                }
                if let Some((v, true_nonzero, false_nonzero)) = guard {
                    let proves_nonzero = if is_true_branch(&branch.ctor) {
                        true_nonzero
                    } else {
                        false_nonzero
                    };
                    if proves_nonzero {
                        let idx = v + branch.binders;
                        if let Some(entry) = inner.get_mut(idx) {
                            entry.nonzero = true;
                        }
                    }
                }
                check_calls(indices, caller, arity, &branch.body, &inner, edges)?;
            }
            Ok(())
        }
        Tm::Eq(a, b, c) => {
            check_calls(indices, caller, arity, a, env, edges)?;
            check_calls(indices, caller, arity, b, env, edges)?;
            check_calls(indices, caller, arity, c, env, edges)
        }
        Tm::J {
            ty,
            lhs,
            rhs,
            proof,
            motive,
            refl_case,
        } => {
            check_calls(indices, caller, arity, ty, env, edges)?;
            check_calls(indices, caller, arity, lhs, env, edges)?;
            check_calls(indices, caller, arity, rhs, env, edges)?;
            check_calls(indices, caller, arity, proof, env, edges)?;
            check_calls(indices, caller, arity, motive, env, edges)?;
            check_calls(indices, caller, arity, refl_case, env, edges)
        }
        Tm::Var(_)
        | Tm::Const(_)
        | Tm::Type(_)
        | Tm::Prop
        | Tm::PrimTy(_)
        | Tm::PrimLit(_)
        | Tm::NatLit(_) => Ok(()),
    }
}

fn record_call(
    indices: &HashMap<&str, usize>,
    caller: usize,
    arity: usize,
    name: &str,
    args: &[&RcTm],
    env: &Env,
    edges: &mut Vec<Edge>,
) -> Result<()> {
    let callee = *indices.get(name).expect("callee must be in group");
    let mut rels = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        let arg_rels = size_of(arg, env, arity);
        let rel = if i < arity {
            match arg_rels.get(i).copied().unwrap_or(Rel::Unknown) {
                Rel::Less => EdgeRel::Less,
                Rel::Equal => EdgeRel::Equal,
                Rel::Unknown => EdgeRel::Unknown,
            }
        } else {
            EdgeRel::Unknown
        };
        rels.push(rel);
    }
    edges.push(Edge {
        caller,
        callee,
        rels,
    });
    Ok(())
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

fn is_true_branch(ctor: &str) -> bool {
    ctor == "True" || ctor.ends_with("::True")
}

fn is_u32_zero(tm: &Tm) -> bool {
    matches!(tm, Tm::PrimLit(PrimLit::U32(0)))
}

fn is_u32_one(tm: &Tm) -> bool {
    matches!(tm, Tm::PrimLit(PrimLit::U32(1)))
}

/// If `scrut` is a zero comparison, return the variable and whether the
/// True/False branches prove it non-zero.
fn comparison_zero_var(scrut: &RcTm) -> Option<(usize, bool, bool)> {
    if let Tm::PrimOp(op, args) = &**scrut
        && args.len() == 2
    {
        if let (Tm::Var(i), zero) = (&*args[0], &*args[1])
            && is_u32_zero(zero)
        {
            match op {
                PrimOp::Eq => return Some((*i, false, true)),
                PrimOp::Ne => return Some((*i, true, false)),
                PrimOp::Gt => return Some((*i, true, false)),
                _ => {}
            }
        }
        if let (zero, Tm::Var(i)) = (&*args[0], &*args[1])
            && is_u32_zero(zero)
        {
            match op {
                PrimOp::Eq => return Some((*i, false, true)),
                PrimOp::Ne => return Some((*i, true, false)),
                PrimOp::Lt => return Some((*i, true, false)),
                _ => {}
            }
        }
    }
    None
}

/// Compute the structural relation of an expression to the parameters. Only
/// variables, beta-redexes, and guarded machine-word decrements carry a
/// relation; everything else is conservative.
fn size_of(tm: &RcTm, env: &Env, arity: usize) -> Rels {
    match &**tm {
        Tm::Var(i) => env
            .get(*i)
            .map(|e| e.rels.clone())
            .unwrap_or_else(|| unknown(arity)),
        Tm::App(f, a) => {
            if let Tm::Lam { body, .. } = &**f {
                let arg_rels = size_of(a, env, arity);
                let arg_nonzero = match &**a {
                    Tm::Var(i) => env.get(*i).is_some_and(|e| e.nonzero),
                    _ => false,
                };
                let mut inner = env.clone();
                inner.insert(
                    0,
                    Entry {
                        rels: arg_rels,
                        nonzero: arg_nonzero,
                    },
                );
                size_of(body, &inner, arity)
            } else {
                unknown(arity)
            }
        }
        Tm::PrimOp(PrimOp::Sub, args) if args.len() == 2 && is_u32_one(&args[1]) => {
            if let Tm::Var(i) = &*args[0]
                && env.get(*i).is_some_and(|e| e.nonzero)
            {
                let base = &env[*i].rels;
                base.iter()
                    .map(|r| match r {
                        Rel::Equal | Rel::Less => Rel::Less,
                        Rel::Unknown => Rel::Unknown,
                    })
                    .collect()
            } else {
                unknown(arity)
            }
        }
        _ => unknown(arity),
    }
}

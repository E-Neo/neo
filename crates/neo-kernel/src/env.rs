use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::core::RcTm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Prop,
    Type(u32),
}

impl Sort {
    pub fn level(self) -> u32 {
        match self {
            Sort::Prop => 0,
            Sort::Type(u) => u,
        }
    }

    pub fn max(a: Sort, b: Sort) -> Sort {
        Sort::Type(a.level().max(b.level()))
    }
}

#[derive(Clone, Debug)]
pub struct CtorInfo {
    pub name: String,
    pub enum_name: String,
    pub index: usize,
    pub num_params: usize,
    pub num_fields: usize,
    pub ty: RcTm,
}

impl CtorInfo {
    pub fn arity(&self) -> usize {
        self.num_params + self.num_fields
    }
}

#[derive(Clone, Debug)]
pub struct EnumInfo {
    pub name: String,
    pub param_names: Vec<String>,
    pub param_tys: Vec<RcTm>,
    pub sort: Sort,
    pub ctors: Vec<CtorInfo>,
    /// True when a `Prop`-sorted enum may be eliminated into a `Type`:
    /// the enum is empty, or it has exactly one constructor and every field
    /// is itself a proposition. This is the singleton-elimination rule.
    pub prop_eliminable: bool,
}

#[derive(Clone, Debug)]
pub struct StructField {
    pub name: String,
    /// The declared field type, in the context of the struct's parameters.
    pub ty: RcTm,
}

/// Surface metadata for a `struct`, which lowers to a one-constructor enum.
/// The kernel itself never consults this: field reads elaborate to a match.
#[derive(Clone, Debug)]
pub struct StructInfo {
    /// Canonical constructor key, `Type::Ctor`.
    pub ctor: String,
    pub fields: Vec<StructField>,
}

/// How a call argument is passed. This is calling-convention metadata used by
/// the backend to decide ownership and destruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ownership {
    Owned,
    Borrowed,
    MutBorrowed,
}

#[derive(Clone, Debug)]
pub enum GlobalDef {
    Fn {
        ty: RcTm,
        body: Option<RcTm>,
        num_params: usize,
        /// The number of explicit parameters. Methods use this to require a
        /// full argument list without confusing a function-valued result with
        /// more declared parameters.
        num_explicit: usize,
        /// Ownership of each parameter, in declaration order, for the backend.
        modes: Vec<Ownership>,
        /// A body may only be unfolded once it has passed the authoritative
        /// recursion and kernel checks. Unchecked bodies stay opaque.
        checked: bool,
    },
    Ctor {
        enum_name: String,
        index: usize,
        ty: RcTm,
        arity: usize,
    },
}

#[derive(Clone, Debug)]
pub struct ExternInfo {
    /// The declared type of the capability. Its result must be `IO[T]`.
    pub ty: RcTm,
    /// The capability import string, for example
    /// `wasi:cli/stderr@0.2.9#write`.
    pub import: String,
}

/// The visibility site of a surface item. An item is visible from its
/// declaring module and that module's descendants; `public` items are visible
/// everywhere.
#[derive(Clone, Debug)]
pub struct ItemVisibility {
    pub module: String,
    pub public: bool,
}

impl ItemVisibility {
    pub fn visible_from(&self, module: &str) -> bool {
        self.public
            || self.module.is_empty()
            || module == self.module
            || module.starts_with(&format!("{}::", self.module))
    }
}

/// Surface-level name metadata shared by the resolver and the REPL.
///
/// The kernel never consults these fields; they only describe how canonical
/// names are spelled and reached.
#[derive(Clone, Debug, Default)]
pub struct SurfaceNames {
    /// Simple names auto-imported from the prelude, mapped to canonical
    /// candidates. A name may have several candidates when a type and a
    /// constructor share a spelling, such as `True`.
    pub prelude: HashMap<String, Vec<String>>,
    /// Canonical module paths known to surface name resolution.
    pub modules: HashSet<String>,
    /// Canonical item keys to their visibility site.
    pub visibility: HashMap<String, ItemVisibility>,
    /// Root-level simple names, for incremental REPL resolution.
    pub root: HashMap<String, Vec<String>>,
    /// Root-level module names, for incremental REPL resolution.
    pub root_modules: HashSet<String>,
}

/// A content-addressed table for interned names. The interpreter uses dense
/// indices, while compiled code uses the runtime interner's descriptor
/// pointers; both satisfy the same invariant: equal bytes map to one id, and
/// `show` recovers the bytes.
#[derive(Clone, Debug, Default)]
pub struct SymbolTable {
    bytes: Vec<Rc<[u8]>>,
    index: HashMap<Vec<u8>, u32>,
}

impl SymbolTable {
    pub fn intern(&mut self, bytes: &[u8]) -> u32 {
        if let Some(&id) = self.index.get(bytes) {
            return id;
        }
        let id = self.bytes.len() as u32;
        self.bytes.push(Rc::from(bytes));
        self.index.insert(bytes.to_vec(), id);
        id
    }

    pub fn get(&self, id: u32) -> Option<Rc<[u8]>> {
        self.bytes.get(id as usize).cloned()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Globals {
    pub defs: HashMap<String, GlobalDef>,
    pub enums: HashMap<String, EnumInfo>,
    pub structs: HashMap<String, StructInfo>,
    pub externs: HashMap<String, ExternInfo>,
    pub names: SurfaceNames,
    pub symbols: Rc<RefCell<SymbolTable>>,
}

impl Globals {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_fn_placeholder(
        &mut self,
        name: impl Into<String>,
        ty: RcTm,
        num_params: usize,
        num_explicit: usize,
    ) {
        self.defs.insert(
            name.into(),
            GlobalDef::Fn {
                ty,
                body: None,
                num_params,
                num_explicit,
                modes: Vec::new(),
                checked: false,
            },
        );
    }

    /// Commit a body that has already passed the recursion checker and the
    /// kernel type check. Only committed bodies are unfolded by evaluation.
    pub fn set_fn_body(&mut self, name: &str, body: RcTm) {
        if let Some(GlobalDef::Fn {
            body: b, checked, ..
        }) = self.defs.get_mut(name)
        {
            *b = Some(body);
            *checked = true;
        }
    }

    pub fn set_fn_modes(&mut self, name: &str, modes: Vec<Ownership>) {
        if let Some(GlobalDef::Fn { modes: m, .. }) = self.defs.get_mut(name) {
            *m = modes;
        }
    }

    pub fn get_fn_modes(&self, name: &str) -> Option<&[Ownership]> {
        match self.defs.get(name) {
            Some(GlobalDef::Fn { modes, .. }) => Some(modes),
            _ => None,
        }
    }

    pub fn get_fn_body(&self, name: &str) -> Option<&RcTm> {
        match self.defs.get(name) {
            Some(GlobalDef::Fn {
                body: Some(b),
                checked: true,
                ..
            }) => Some(b),
            _ => None,
        }
    }

    pub fn get_fn_num_params(&self, name: &str) -> Option<usize> {
        match self.defs.get(name) {
            Some(GlobalDef::Fn { num_params, .. }) => Some(*num_params),
            _ => None,
        }
    }

    pub fn get_fn_num_explicit(&self, name: &str) -> Option<usize> {
        match self.defs.get(name) {
            Some(GlobalDef::Fn { num_explicit, .. }) => Some(*num_explicit),
            _ => None,
        }
    }

    /// A view of the globals in which the listed definitions are opaque.
    /// Used by the program checker so that checking a definition never
    /// depends on the body currently being checked.
    pub fn sealed(&self, names: &[&str]) -> Globals {
        let mut sealed = self.clone();
        for name in names {
            if let Some(GlobalDef::Fn { body, checked, .. }) = sealed.defs.get_mut(*name) {
                *body = None;
                *checked = false;
            }
        }
        sealed
    }

    /// Names of all functions with a committed body, in deterministic order.
    pub fn fn_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .defs
            .iter()
            .filter_map(|(name, def)| match def {
                GlobalDef::Fn {
                    body: Some(_),
                    checked: true,
                    ..
                } => Some(name.clone()),
                _ => None,
            })
            .collect();
        names.sort();
        names
    }

    pub fn get_ty(&self, name: &str) -> Option<&RcTm> {
        match self.defs.get(name) {
            Some(GlobalDef::Fn { ty, .. }) => Some(ty),
            Some(GlobalDef::Ctor { ty, .. }) => Some(ty),
            None => None,
        }
    }

    pub fn add_extern(&mut self, name: impl Into<String>, info: ExternInfo) {
        self.externs.insert(name.into(), info);
    }

    pub fn get_extern(&self, name: &str) -> Option<&ExternInfo> {
        self.externs.get(name)
    }

    pub fn is_extern(&self, name: &str) -> bool {
        self.externs.contains_key(name)
    }

    /// Extern names in deterministic order.
    pub fn extern_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.externs.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn get_ctor(&self, name: &str) -> Option<&CtorInfo> {
        match self.defs.get(name) {
            Some(GlobalDef::Ctor {
                enum_name, index, ..
            }) => self.enums.get(enum_name).and_then(|e| e.ctors.get(*index)),
            _ => None,
        }
    }

    pub fn get_ctor_info(&self, enum_name: &str, index: usize) -> Option<&CtorInfo> {
        self.enums.get(enum_name).and_then(|e| e.ctors.get(index))
    }

    pub fn get_enum(&self, name: &str) -> Option<&EnumInfo> {
        self.enums.get(name)
    }

    pub fn sort_of_enum(&self, name: &str) -> Option<Sort> {
        self.enums.get(name).map(|e| e.sort)
    }

    pub fn is_constructor(&self, name: &str) -> bool {
        matches!(self.defs.get(name), Some(GlobalDef::Ctor { .. }))
    }

    pub fn ctor_arity(&self, enum_name: &str, index: usize) -> Option<usize> {
        self.enums
            .get(enum_name)
            .and_then(|e| e.ctors.get(index))
            .map(|c| c.arity())
    }

    /// The prelude `Bool` constructor for a truth value.
    ///
    /// Primitive comparisons reduce to these constructors. If the prelude is
    /// missing `Bool`, or names its constructors differently, comparisons stay
    /// neutral instead of inventing a representation.
    pub fn bool_ctor(&self, value: bool) -> Option<(String, usize)> {
        let info = self.enums.get("Bool")?;
        let name = if value { "True" } else { "False" };
        let index = info.ctors.iter().position(|c| c.name == name)?;
        Some((info.name.clone(), index))
    }
}

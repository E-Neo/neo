//! File-backed module loading.
//!
//! `mod name;` is expanded before resolution. A child module is looked up
//! first as `name.neo` and then as `name/mod.neo` in the declaring module's
//! directory. Loaded files keep their own directory for their children.

use std::path::{Path, PathBuf};

use crate::parser::parse_source_in_file;
use crate::surface::{Item, ModDecl, Program};
use neo_common::error::{Error, Result};

/// Read and parse a source file, recursively expanding `mod name;`.
pub fn parse_file(path: impl AsRef<Path>) -> Result<Program> {
    parse_file_mode(path, false)
}

/// Read and parse a verification target, retaining `#[theorem]` functions and
/// `#[cfg(theorem)]` modules for independent kernel checking.
pub fn parse_file_theorems(path: impl AsRef<Path>) -> Result<Program> {
    parse_file_mode(path, true)
}

fn parse_file_mode(path: impl AsRef<Path>, theorems: bool) -> Result<Program> {
    let path = path.as_ref();
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut stack = Vec::new();
    let mut files = Vec::new();
    let items = load_file(path, dir, &mut stack, &mut files, theorems)?;
    Ok(Program { items, files })
}

fn strip_theorem_attributes(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#[theorem]") || trimmed.starts_with("#[cfg(theorem)]") {
            if line.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        out.push_str(line);
    }
    out
}

fn load_file(
    path: &Path,
    module_dir: &Path,
    stack: &mut Vec<PathBuf>,
    files: &mut Vec<String>,
    theorems: bool,
) -> Result<Vec<Item>> {
    let identity = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if stack.contains(&identity) {
        let chain = stack
            .iter()
            .chain(std::iter::once(&identity))
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(" -> ");
        return Err(Error::new(format!("cyclic module files: {}", chain)));
    }
    stack.push(identity);
    let source = std::fs::read_to_string(path)
        .map_err(|e| Error::new(format!("cannot read `{}`: {}", path.display(), e)))?;
    let source = if theorems {
        strip_theorem_attributes(&source)
    } else {
        source
    };
    let file = files.len() as u32;
    files.push(path.display().to_string());
    let program = parse_source_in_file(&source, file).map_err(|e| in_file(path, e))?;
    let items = expand_items(program.items, module_dir, stack, files, theorems)?;
    stack.pop();
    Ok(items)
}

fn expand_items(
    items: Vec<Item>,
    module_dir: &Path,
    stack: &mut Vec<PathBuf>,
    files: &mut Vec<String>,
    theorems: bool,
) -> Result<Vec<Item>> {
    items
        .into_iter()
        .map(|item| match item {
            Item::Mod(decl) => expand_module(decl, module_dir, stack, files, theorems),
            other => Ok(other),
        })
        .collect()
}

fn expand_module(
    decl: ModDecl,
    module_dir: &Path,
    stack: &mut Vec<PathBuf>,
    files: &mut Vec<String>,
    theorems: bool,
) -> Result<Item> {
    let ModDecl {
        name,
        is_pub,
        items,
        span,
    } = decl;
    let child_dir = module_dir.join(&name);
    let items = match items {
        Some(items) => expand_items(items, &child_dir, stack, files, theorems)?,
        None => {
            let file = module_file(module_dir, &name, span)?;
            load_file(&file, &child_dir, stack, files, theorems)?
        }
    };
    Ok(Item::Mod(ModDecl {
        name,
        is_pub,
        items: Some(items),
        span,
    }))
}

fn module_file(module_dir: &Path, name: &str, span: neo_common::error::Span) -> Result<PathBuf> {
    let flat = module_dir.join(format!("{name}.neo"));
    let nested = module_dir.join(name).join("mod.neo");
    match (flat.is_file(), nested.is_file()) {
        (true, false) => Ok(flat),
        (false, true) => Ok(nested),
        (true, true) => Err(Error::at(
            span,
            format!(
                "module `{}` is ambiguous: both `{}` and `{}` exist",
                name,
                flat.display(),
                nested.display()
            ),
        )),
        (false, false) => Err(Error::at(
            span,
            format!(
                "cannot find module `{}`: expected `{}` or `{}`",
                name,
                flat.display(),
                nested.display()
            ),
        )),
    }
}

fn in_file(path: &Path, mut error: Error) -> Error {
    error.message = format!("{}: {}", path.display(), error.message);
    error
}

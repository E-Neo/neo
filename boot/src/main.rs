use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use neo::core::{PrimLit, PrimTy};
use neo::display::{print_value, whnf};
use neo::elab::{elab_infer, elaborate_program};
use neo::env::Globals;
use neo::error::{Error, Result};
use neo::eval::{eval, force};
use neo::parser::{parse_expr_source, parse_source};
use neo::prelude::new_globals;
use neo::pretty::show_val;
use neo::value::{V, Val};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = run_with_stack(args);
    match result {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("error: {}", e);
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn run_with_stack(args: Vec<String>) -> Result<u8> {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(move || run(&args))
        .map_err(|e| Error::new(format!("cannot start compiler thread: {e}")))?
        .join()
        .map_err(|_| Error::new("compiler thread panicked"))?
}

#[cfg(target_family = "wasm")]
fn run_with_stack(args: Vec<String>) -> Result<u8> {
    run(&args)
}

fn run(args: &[String]) -> Result<u8> {
    match args.first().map(String::as_str) {
        None => repl().map(|()| 0),
        Some("-h") | Some("--help") => {
            print_help();
            Ok(0)
        }
        Some("-V") | Some("--version") => {
            println!("neo {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Some("build") => build_command(&args[1..]).map(|()| 0),
        Some("verify") => verify_command(&args[1..]).map(|()| 0),
        Some("run") | Some("check") => Err(Error::new(format!(
            "`neo {}` is not a subcommand; use `neo <file.neo>` or `neo build <file.neo>`",
            args[0]
        ))),
        Some(path) => interpret_file(path),
    }
}

fn print_help() {
    println!(
        "neo {} - a dependently typed language for WASI 0.2\n\
         \n\
         Usage:\n\
           neo                 start the REPL\n\
           neo <file.neo>      interpret a file\n\
           neo build <file.neo> [-o out.wasm]\n\
                               compile to a WASI 0.2 component\n\
         \n\
         Options:\n\
           -h, --help          show this help\n\
           -V, --version       show the version",
        env!("CARGO_PKG_VERSION")
    );
}

fn interpret_file(path: &str) -> Result<u8> {
    let program = neo::load::parse_file(path)?;
    let mut globals = new_globals()?;
    elaborate_program(&mut globals, &program).map_err(|e| with_file(&program, e))?;
    run_main(&globals)
}

fn build_command(args: &[String]) -> Result<()> {
    let mut input: Option<String> = None;
    let mut output: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" => {
                i += 1;
                let out = args.get(i).ok_or_else(|| Error::new("`-o` needs a path"))?;
                output = Some(PathBuf::from(out));
            }
            flag if flag.starts_with('-') => {
                return Err(Error::new(format!("unknown option `{}`", flag)));
            }
            file => {
                if input.is_some() {
                    return Err(Error::new("`neo build` takes one input file"));
                }
                input = Some(file.to_string());
            }
        }
        i += 1;
    }
    let input = input.ok_or_else(|| Error::new("`neo build` needs an input file"))?;
    let output = output.unwrap_or_else(|| {
        let mut p = PathBuf::from(&input);
        p.set_extension("wasm");
        p
    });
    let program = neo::load::parse_file(&input)?;
    let mut globals = new_globals()?;
    elaborate_program(&mut globals, &program).map_err(|e| with_file(&program, e))?;
    ensure_main(&globals)?;
    neo::codegen::build_component(&globals, &output)
        .map_err(|e| Error::new(format!("code generation failed: {}", e)))?;
    println!("wrote {}", output.display());
    Ok(())
}

fn verify_command(args: &[String]) -> Result<()> {
    let mut input: Option<String> = None;
    for arg in args {
        match arg.as_str() {
            "--summary" | "-q" => {}
            flag if flag.starts_with('-') => {
                return Err(Error::new(format!("unknown option `{}`", flag)));
            }
            file => {
                if input.is_some() {
                    return Err(Error::new("`neo verify` takes one input file"));
                }
                input = Some(file.to_string());
            }
        }
    }
    let input = input.ok_or_else(|| Error::new("`neo verify` needs an input file"))?;
    let program = neo::load::parse_file_theorems(&input)?;
    let mut globals = new_globals()?;
    elaborate_program(&mut globals, &program).map_err(|e| with_file(&program, e))?;
    Ok(())
}

fn run_main(globals: &Globals) -> Result<u8> {
    let ty = ensure_main(globals)?;
    let action = eval(globals, &Vec::new(), &neo::core::const_("main"));
    let value = whnf(
        globals,
        neo::host::run_action(globals, &mut neo::host::StdioHost, &action)?,
    );
    // The produced value is discarded; programs print through `stdout::write`
    // or `stderr::write`. `U32` still supplies the process exit status.
    let status = match (&*force(globals, ty), &*value) {
        (Val::PrimTy(PrimTy::U32), Val::PrimLit(PrimLit::U32(n))) => *n as u8,
        _ => 0,
    };
    Ok(status)
}

fn ensure_main(globals: &Globals) -> Result<V> {
    let ty = globals
        .get_ty("main")
        .ok_or_else(|| Error::new("this program needs `fn main(): IO[T]`"))?;
    let ty_v = force(globals, eval(globals, &Vec::new(), ty));
    if let Val::Pi(..) = &*ty_v {
        return Err(Error::new("`main` must not take parameters"));
    }
    let result = match &*ty_v {
        Val::Io(inner) => inner.clone(),
        _ => {
            return Err(Error::new(format!(
                "`main` must have type `IO[T]`, found `{}`",
                show_val(globals, 0, &ty_v)
            )));
        }
    };
    Ok(result)
}

fn with_file(program: &neo::surface::Program, mut e: Error) -> Error {
    if let Some(span) = e.span
        && let Some(path) = program.files.get(span.file as usize)
    {
        e.file = Some(path.clone());
    }
    e
}

fn repl() -> Result<()> {
    let mut globals = new_globals()?;
    println!("neo {} (type :help for help)", env!("CARGO_PKG_VERSION"));
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        print!("neo> ");
        io::stdout().flush().ok();
        let line = match lines.next() {
            Some(Ok(l)) => l,
            Some(Err(e)) => return Err(Error::new(e.to_string())),
            None => break,
        };
        let mut input = line.trim().to_string();
        if input.is_empty() {
            continue;
        }
        if input == ":q" || input == ":quit" || input == ":exit" {
            break;
        }
        if input == ":help" {
            println!(
                "enter declarations (`mod ...`, `use ...`, `enum ...`, `impl ...`, `fn ...`)\n\
                 or expressions\n\
                 :quit  leave the REPL\n\
                 :help  show this message"
            );
            continue;
        }
        while brace_depth(&input) > 0 {
            print!("...> ");
            io::stdout().flush().ok();
            match lines.next() {
                Some(Ok(l)) => {
                    input.push('\n');
                    input.push_str(&l);
                }
                _ => break,
            }
        }
        if is_declaration(&input) {
            match parse_source(&input).and_then(|p| elaborate_program(&mut globals, &p)) {
                Ok(()) => println!("ok"),
                Err(e) => eprintln!("error: {}", e),
            }
        } else {
            match eval_expression(&globals, &input) {
                Ok(text) => println!("{}", text),
                Err(e) => eprintln!("error: {}", e),
            }
        }
    }
    Ok(())
}

fn brace_depth(s: &str) -> i32 {
    let mut d = 0;
    for c in s.chars() {
        match c {
            '{' => d += 1,
            '}' => d -= 1,
            _ => {}
        }
    }
    d
}

fn is_declaration(s: &str) -> bool {
    let t = s.trim_start();
    let t = t.strip_prefix("pub ").unwrap_or(t).trim_start();
    if t.starts_with("enum ")
        || t.starts_with("mod ")
        || t.starts_with("use ")
        || t.starts_with("impl ")
        || t.starts_with("extern ")
    {
        return true;
    }
    // `fn name(` is a declaration; `fn(` is a lambda expression.
    if let Some(rest) = t.strip_prefix("fn ") {
        return rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    }
    false
}

fn eval_expression(globals: &Globals, src: &str) -> Result<String> {
    let expr = parse_expr_source(src)?;
    let expr = neo::resolve::resolve_expression(globals, &expr)?;
    let mut ctx = neo::check::Ctx::new();
    let (tm, ty) = elab_infer(globals, &mut ctx, &expr)?;
    neo::check::check(globals, &mut ctx, &tm, &ty).map_err(|e| {
        Error::at(
            expr.span(),
            format!("kernel rejected this expression: {}", e.message),
        )
    })?;
    let value = force(globals, eval(globals, &ctx.env, &tm));
    print_value(globals, &value).ok_or_else(|| {
        Error::new(format!(
            "cannot display a value of type `{}`",
            show_val(globals, ctx.level(), &ty)
        ))
    })
}

# Stage 1 kernel slice

This is the first ported kernel slice: core terms, values, evaluation, quoting,
and conversion, written in Neo.

## Representation

- `Tm` and `Val` encode argument lists with `TNil`/`TCons` and
  `VNil`/`VCons`. A `List[Tm]` or `List[Val]` field would be a nested inductive
  and is rejected by the positivity checker.
- Environments are functions `fn(U32) -> Val`, using de Bruijn indices.
- Evaluation and quoting take explicit `Nat` fuel; every recursive call
  decreases it.
- Pi and lambda closures store their body plus the environment, not a
  function over values. Conversion applies them to fresh `VVars`.

## Covered

- `Var`, `Const`, `Ty`, `PropTy`, `Ind`, `Ctor`, `Pi`, `Lam`, and `App`.
- TList/TNil list nodes.
- `eval`, `quote`, `normalize`, and `conv`.
- Sorts and `infer`/`check` for variables, universes, Pi, lambda, and
  application, with a `List[Val]` context and context-environment functions.
- A Stage 1 global environment (`EnumInfo`/`CtorInfo`/`CtorList`) and typing
  for enum values and constructor applications via `apply_type`.
- A `Match` term, encoded branch lists, branch checking and inference with
  constructor field telescopes, exhaustiveness checks, and constructor
  reduction during evaluation.
- A first-order index unifier for match refinement. Rigid constructor and
  enum clashes mark a constructor impossible; stuck or cyclic equations make
  the branch unrefinable and are reported as errors. Solutions are normalized
  eagerly, applied to field and context types, type-checked against the
  variable's declared type, and checked against the refined scrutinee type.
  Impossible constructors are skipped and their branch bodies are not
  checked.
- A primitive slice for `U32`, `String`, and `Bytes`. Types are
  `Ind("U32")`/`Ind("String")`/`Ind("Bytes")`, literals are encoded as
  constructors, and primitive operations are applications of `Const` names
  matching Stage 0's `PrimOp` names. Primitive signatures cover arithmetic,
  bitwise, comparison, string, and bytes operations; literal `U32` operations
  reduce during evaluation.
- Global functions, externs, and `IO` are encoded through the existing enum
  globals: each global name maps to a synthetic `EnumData` whose first
  constructor carries the global's type. `IO` is a synthetic indexed enum with
  `pure` and `bind` constructors, so `IO[T]`, `IO::pure`, and `IO::bind` type
  check without adding new kernel value constructors.
- `Eq`, `ReflTm`, and a first `J` slice. Equality values are encoded as
  `VInd("Eq", ...)` and proofs as `VCtor("Refl", ...)`, so the existing
  conversion code handles them. `Refl` checks both sides against the value;
  `J` checks the proof and reduces to its `refl_case`; it also applies the
  motive to both sides, checks `refl_case` against `motive(lhs)`, and checks
  the expected type against `motive(rhs)`. `infer` can infer a non-dependent
  match from its first branch and a J result from its motive. A `J` on an
  unreduced proof is kept stuck as an encoded application spine headed by
  `prim:J`; `quote` reconstructs a `J` term from that spine and `conv` compares
  stuck spines structurally, matching Stage 0's neutral `J`.
- A conservative positivity check over enum constructor telescopes. Direct
  positive occurrences are accepted; negative occurrences in function
  domains and nested occurrences under another type constructor are rejected.
- A pretty printer for the current term subset, including U32 decimal
  formatting, de Bruijn names, Pi/lambda/application printing, and equality.
- A conservative termination check. Function bodies are traversed with a set
  of variables known to be strict subterms; match branch fields are added to
  that set, and every recursive call must pass one of them (or a constructor
  built from one).
- Alpha-renamed lambdas, different universes, unbound variables, fuel
  exhaustion, identity checking, a type error, Pi inference, and application
  inference are tested.

- Differential refinement acceptance against Stage 0 for indexed `Vec`,
  skipped impossible branches, non-refinable indices, and cyclic solutions.
- A kernel verdict differential covers acceptance and rejection for functions,
  Pi/application, enums and matches, nested and catch-all patterns,
  parameterized data, recursion, positivity, termination, `Eq`/`Refl`, U32,
  String/Bytes primitives, and `IO`.
- A type-dump differential compares inferred global signatures with Stage 0's
  pretty printer for monomorphic, higher-order, List, Option, and Result types.
- `infer_sort` now computes the sort of a Pi type, so higher-order parameter
  types are accepted. Declared signatures are validated with `infer`, rejecting
  unknown types in parameter and result positions.
- Match elaboration supports trailing variable and wildcard arms. The whole
  match is scoped under a binding for the scrutinee, so a catch-all body can
  refer to the matched value and every constructor gets a branch.
- Binary operators cover U32 arithmetic and comparisons, Nat arithmetic and
  comparisons through synthetic `nat_*` globals, and boolean equality for
  U32, Nat, Bool, Unit, String, and Bytes.
- Enum declarations support parameterized and indexed constructors, including
  dependent result indices such as `Vec[A, n]` and `Vec[A, Succ(m)]`.
- Signature and enum types are lowered after elaboration: constructor
  applications in index positions become constructor terms, while type
  constructors stay `Ind`. Parameter domains are re-evaluated in their
  dependent context so indexed function calls and constructors agree.
- Match branch bodies are elaborated in check mode against the expected type,
  and constructor checks instantiate the constructor's parameters from that
  expected type. The application spine is kept in source order and recursive
  calls are not delta-reduced.
- Enums and externs declared inside inline modules are prefixed like functions.
  User constructors have qualified keys (`Color::Red`), lookup accepts exact or
  suffix paths, and check-mode construction selects the constructor belonging
  to the expected enum, so duplicate constructor names across enums are
  disambiguated.
- `frontend/resolve.neo` collects declarations, constructor keys, and `use`
  aliases, then rewrites bare references with their module prefix and
  constructor references with their qualified key. It tracks parameters,
  lambda binders, block bindings, and pattern variables so locals are never
  prefixed. Inline modules with local calls, local enums, `use super::...`,
  and `use ...::{a}` groups elaborate through it.
- A Rust test harness expands the real `stage1/` file-module tree into inline
  modules and asks Stage 1 to elaborate the combined source. The harness also
  reports the first failing declaration and phase. Self-elaboration currently
  stops at `kernel::core::eval` with elaborator fuel exhaustion; the harness
  tests are ignored until that is fixed. The runtime file loader and Neo-side
  `impl` lowering remain.

## Next

- Full Stage 0 verdict and type parity on the complete soundness suite.
- Full frontend, codegen, and self-compilation milestones.

## Frontend, codegen, and driver slices

`stage1/frontend/full_lexer.neo` is the full Stage 1 lexer. It handles every
Stage 0 token, line comments, nested `()`/`[]` newline suppression,
identifiers with primes, `u32` suffixes, string and bytes literals with
escapes, and all multi-character operators. Tokens are compared against the
Stage 0 lexer on valid and invalid sources.

`stage1/frontend/surface.neo` holds the surface AST in one `Surf` enum.
Lists use `SNil`/`SCons` and options use `ONone`/`OSome` because nested
inductives are rejected by the positivity checker. Empty strings stand for
absent aliases, field names, binder names, and namespaces.

`stage1/frontend/full_parser.neo` ports the full Stage 0 grammar: modules,
`use` trees, enums and constructors, `impl` blocks, externs, parameters,
function types and lambdas, all operator levels, application, methods,
matches, patterns, blocks, bindings, equality, ascription, and universes.
Tokens are threaded as a remaining list and every entry point carries fuel,
so the mutually recursive descent is structurally decreasing. Parse
acceptance is compared against Stage 0 on valid and invalid sources.

`stage1/elab.neo` is the first elaborator slice. It turns `Surf` into kernel
terms for single top-level functions: primitive and function types,
parameters, variables, application, U32 operators, blocks with typed or
inferred bindings, lambdas, ascription, and function-type-valued parameters.
It checks each body against the declared return type with the Stage 1 kernel.
Multiple top-level functions are elaborated in two passes: signatures first,
then bodies, so forward references and self-recursion type-check. The global
table is built from those signatures and passed to the kernel as synthetic
enum entries.

Enum declarations are elaborated with constructor telescopes and added to the
global table. Constructors are available as typed global entries, so nullary
and applied constructor expressions type-check. Flat match patterns are
elaborated into kernel branch lists, including nullary constructors and
variable-bound fields.

A minimal prelude table supplies `Nat`, `Bool`, `Unit`, `List`, `Option`, and
`Result` types plus `Zero`/`Succ`/`True`/`False` constructors. Nat numerals
elaborate to `Succ` chains.

Constructor expressions are lowered from global constants to actual kernel
`Ctor` terms after elaboration, including Nat and Bool constructors. These
terms evaluate and reduce to kernel constructor values. Constructor argument
types are checked during inference, so an ill-typed field is rejected.

Parameterized constructors use the expected type to supply their implicit
parameters: `Nil`, `Cons`, `None`, `Some`, `Ok`, and `Err` work with
`List`/`Option`/`Result` expected types, including nested applications and
field checking. Function calls in checked positions elaborate their arguments
against the function's declared parameter types, so constructors such as
`first(Nil)` and `take(Some(1u32))` receive the needed expected type.

Primitive method calls lower to primitive operations: `String.length`,
`slice`, `concat`, `to_bytes`; `Bytes.length`, `slice`, `concat`, `get`; and
`U32.to_byte`. Receiver and argument types are checked.

Equality expressions elaborate to kernel `Eq`, with the right-hand side
checked against the left-hand side's type. `Refl` is accepted when the
expected type is an equality type.

Non-recursive global function bodies are inlined into later definitions
(delta reduction), so calls such as `add1(2u32)` reduce during evaluation.
Recursive definitions are left as calls. The kernel now looks up enum sorts
when checking Pi/lambda domains, so inlined functions over enum types work.

Binary operators are type-directed: U32 uses the U32 primitives, while
`==`/`!=` on String and Bytes lower to `str_eq`/`str_ne` and
`bytes_eq`/`bytes_ne`. Unsupported operator/type combinations are rejected.

String literals are encoded as `Const("String:<text>")` and bytes literals as
`Const("Bytes:<hex>")`; the kernel recognizes the prefixes and assigns the
primitive types. This preserves literal content for later evaluation/codegen
without adding new value constructors.

`dump_program` prints each elaborated definition's name and type using the
kernel pretty printer, providing the basis for differential type dumps.

`merge_programs` combines separately parsed `Surf` programs into one item
stream, so multi-file elaboration can be built without a runtime loader.

The parser prefixes functions declared inside inline modules with their module
path and splices inline module items into the surrounding item stream, so
`mod m { pub fn id(...) } fn f() { m::id(...) }` elaborates, including nested
inline modules. File modules, `use` resolution, and `impl` lowering remain.

User enum declarations may have parameters. Constructor telescopes prepend the
enum parameters and default result indices refer back to them, so
`enum Box[A: Type] { Mk(A) }` and `Pair[A, B]` work with expected types such
as `Box[U32]` and `Pair[U32, Bool]`. Dependent result indices that use terms
rather than types remain.

Elaborated definitions are checked for structural termination, and enum
declarations are checked for strict positivity. Non-terminating recursion and
negative occurrences are rejected.

`IO::pure` infers its result type from the value and builds the kernel IO
constructor. `IO::bind` infers the action type and the continuation result
type, applies the continuation to a fresh value to discover its IO result,
and builds the bind constructor. `IO[T]` itself is a prelude type.

List/Option/Result methods, the full prelude method table, and remaining
expression forms remain. Type applications combine the parser's implicit `[...]`
arguments with any explicit `(...)` arguments, so `List[U32]` and
`Result[U32, U32]` elaborate correctly. Nested patterns, dependent
refinement, general implicit inference for functions, methods, and modules
remain.

The arithmetic probe remains the driver's current path until codegen consumes
the kernel terms.

`stage1/codegen/` emits LEB128, wasm sections, and a valid module from
either a constant or an instruction sequence using the new `U32.to_byte`
method. `component::splice` replaces the first core-module section in the
frozen component shell. The shell offsets are constants and must be
regenerated if the shell changes.

`stage1/driver.neo` is a first end-to-end Stage 1 compiler: it reads a source
path and an output path from `env::args`, reads the source, parses the
arithmetic expression, emits a wasm module returning that value, and writes
it to the output path. It builds and runs as a WASI component under wasmtime;
the emitted module validates and returns the parsed value.

# The Neo Core Specification

This document specifies the **trusted core** of Neo: the small calculus that the
kernel re-checks after elaboration. It is the reference for anyone auditing the
proof checker. It describes the rules the implementation actually enforces in
`src/check.rs`, `src/conv.rs`, `src/eval.rs`, `src/quote.rs`,
`src/positivity.rs`, and `src/recursion.rs`.

The surface language, the elaborator, the interpreter, and the WASM backend are
**not** part of the trusted base. They may be replaced or rewritten. The
guarantee is:

> If the kernel accepts a program, then every closed term of a type in that
> program is well-typed in the core calculus below, and reduction is total.

The kernel is the trust anchor because Neo is meant to prove facts about its own
compiler. A bug in the elaborator can at worst produce a term the kernel
rejects; it cannot manufacture a proof the kernel accepts unless it exploits a
bug in the rules written here.

## 1. Terms

Core terms use de Bruijn indices. Variable `0` is the innermost binder.

```text
t, A, B ::=
  | i                       variable (de Bruijn index)
  | c                       global function constant
  | Type u                  universe, u : Nat
  | Prop                    impredicative sort
  | U32                     primitive type
  | String                  primitive UTF-8 byte sequence
  | Bytes                   primitive byte sequence
  | n^32                    primitive literal, n < 2^32
  | s                       primitive string literal
  | b                       primitive bytes literal
  | op(t1, ..., tn)         fully applied primitive operation
  | IO[A]                   action type
  | IO::pure(t)              pure action
  | IO::bind(t, k)           action sequencing
  | fn(x: A) -> B           dependent function type
  | fn(x: A) => t           lambda
  | t(u)                    application
  | E(args)                 enum type former
  | C(args)                 constructor value
  | match m, s { arms }     enum elimination
  | Eq(A, x, y)             equality type
  | Refl(x)                 reflexivity proof
  | J(A, x, y, p, m, r)     equality elimination
```

The core has **no let-binding**. Surface `let` bindings, blocks, and variable
patterns elaborate to `(fn(x: A) => body)(value)`.

The core also has no method concept. A surface method declared inside
`impl Type { ... }` is an ordinary global constant named `Type.name`, and
`e.name(args)` elaborates to that constant applied to `e` followed by the
remaining arguments. Dispatch by receiver type and visibility checks happen
only in the elaborator. Module structure likewise disappears: resolved names
are canonical (`module::item`, `Type::Constructor`).

A `Pi` term also carries a binder name and an `implicit` boolean. Both are
metadata: conversion and type checking ignore them. The flag records whether
the surface binder was written in `[]` so that the elaborator can insert the
corresponding arguments at call sites.

Branches in a `match` are records:

```text
{ ctor: C, binders: n, body: t, impossible: b }
```

`binders` is the number of fields bound by the constructor pattern. The branch
body is checked in the context extended with those fields. Branches are stored
in constructor-declaration order; branch `i` belongs to constructor `i`.

## 2. Contexts and environments

A typing context `Gamma` is an ordered list of entries `(x, A)`. The level of a
context is its length. A variable at level `i` denotes the `i`-th entry, and its
de Bruijn index relative to the end of the context is `level - 1 - i`.

An environment maps a context to values. Evaluation is call-by-name with
sharing through `Rc`. `eval(t, rho)` is defined by structural recursion on `t`
and weak-head reduction of the resulting value. `force` unfolds neutral
computations as needed.

## 3. Values and normalisation by evaluation

```text
v ::=
  | Type u
  | Prop
  | (x: A) -> B            Pi value
  | fn(x: A) => t          closure
  | E(v*)                  enum type
  | C(v*)                  constructor
  | Eq(A, x, y)
  | Refl(x)
  | IO(v)                  action type
  | pure(v)                action that produces `v`
  | bind(m, k)             action that runs `m`, then `k`'s action
  | global c               unapplied function constant
  | neutral
```

Neutrals are stuck variables, globals, applications, matches, and `J`
eliminations. Quote (`quote`) converts a value back to a term at a given level.
All evaluation of well-typed, terminating terms is total; the kernel never
executes a program that has not passed the termination check.

## 4. Judgments

The kernel implements two mutually recursive judgments:

```text
Gamma |- t : A       infer
Gamma |- t <= A      check
```

- `infer` computes a type for `t`.
- `check` verifies `t` against a known expected type. Lambdas and `Refl` are
  checked structurally; every other term is inferred and then compared with
  `conv_ty`.

Type formation uses:

```text
Gamma |- A : Sort
```

where `Sort ::= Prop | Type u`.

### 4.1 Variables and globals

```text
Gamma(x) = A
----------------
Gamma |- x : A

globals(c) = A
----------------
Gamma |- c : A
```

Global function types and bodies are registered before checking. A body is only
unfolded by conversion after it has passed both the termination check and the
kernel's own type check. Before that it is opaque.

### 4.2 Universes

```text
Gamma |- Type u : Type (u + 1)

Gamma |- Prop : Type 0
```

`Prop` is impredicative: if the codomain of a function type is `Prop`, the
whole function type is `Prop` regardless of its domain. `Type` is predicated
and cumulative for type compatibility:

```text
Gamma |- A : Type u       Gamma, x: A |- B : Type v
--------------------------------------------------
Gamma |- (x: A) -> B : Type (max u v)

Gamma, x: A |- B : Prop
-----------------------
Gamma |- (x: A) -> B : Prop
```

Definitional equality is **exact**: `Type u = Type v` only when `u = v`.
Cumulativity (`Type u <= Type v` for `u <= v`) is used only when checking that
one type is usable where another is expected (`conv_ty`), never for equality
inside a type index.

### 4.3 Functions

```text
Gamma |- A : Sort       Gamma, x: A |- t : B
--------------------------------------------
Gamma |- fn(x: A) => t : (x: A) -> B

Gamma |- f : (x: A) -> B       Gamma |- a <= A
------------------------------------------------
Gamma |- f(a) : B[a/x]
```

`check` for a lambda verifies that its domain is convertible to the expected
domain and then checks the body against the instantiated codomain.

### 4.4 Enums

An enum declaration fixes:

```text
enum E(x1: A1, ..., xk: Ak) : Sort {
  C1(fields...) : E(indices...)
  ...
}
```

- Parameters `x1 ... xk` are the first arguments of every occurrence of `E`.
- A constructor's type is a telescope of the parameters, then its fields, ending
  in `E(indices...)`.
- Every constructor must return `E`.
- The number of result indices must equal the number of parameters.

Formation checks each argument against the corresponding parameter type, with
earlier arguments available to later ones:

```text
Gamma |- a1 <= A1
Gamma |- a2 <= A2[a1/x1]
...
Gamma |- E(a1, ..., ak) : Sort
```

Constructor application checks the full telescope (parameters and fields):

```text
Gamma |- C(a1, ..., an) : E(indices...)
```

The kernel computes the type by walking the stored constructor telescope; it
does not trust an index supplied by the elaborator.

### 4.5 Primitive types and operations

A primitive type is an opaque type constant with no constructors:

```text
Gamma |- U32 : Type 0
Gamma |- String : Type 0
Gamma |- Bytes : Type 0
```

A literal inhabits its primitive type directly:

```text
n < 2^32
----------------
Gamma |- n^32 : U32

s is a UTF-8 byte sequence
---------------------------
Gamma |- s : String

b is a byte sequence
--------------------
Gamma |- b : Bytes
```

Operations are fully applied and have fixed signatures. For an operation with
domains `A1, ..., An` and result `R`:

```text
Gamma |- t1 <= A1   ...   Gamma |- tn <= An
--------------------------------------------
Gamma |- op(t1, ..., tn) : R
```

The signatures are:

```text
u32_add, u32_sub, u32_mul     : U32, U32 -> U32
u32_div, u32_rem              : U32, U32 -> U32
u32_and, u32_or, u32_xor      : U32, U32 -> U32
u32_shl, u32_shr              : U32, U32 -> U32
u32_lt, u32_le, u32_gt, u32_ge: U32, U32 -> Bool
u32_eq, u32_ne                : U32, U32 -> Bool

str_length                    : String -> U32
str_slice                     : String, U32, U32 -> String
str_concat                    : String, String -> String
str_eq, str_ne                : String, String -> Bool
str_to_bytes                  : String -> Bytes
str_from_bytes                : Bytes -> String

bytes_length                  : Bytes -> U32
bytes_slice                   : Bytes, U32, U32 -> Bytes
bytes_concat                  : Bytes, Bytes -> Bytes
bytes_eq, bytes_ne            : Bytes, Bytes -> Bool
bytes_get                     : Bytes, U32 -> U32
bytes_utf8_check              : Bytes -> U32
```

`Bool` is the prelude enum; comparisons reduce to its `False` and `True`
constructors. Operations are not values: a bare operation name is not a term,
so it can never escape into a position the evaluator does not reduce. The
`u32_*` names shown above are core operation names; the surface spells those
operations with infix operators and does not expose the names.

Evaluation reduces an operation whose arguments are all literals of the
expected types:

```text
op(l1, ..., ln) --> apply(op, l1, ..., ln)
```

`apply` is total. Arithmetic wraps modulo `2^32`, division and remainder by zero
yield `0`, and shifts use the low five bits of the count. A comparison yields
the corresponding `Bool` constructor. Text operations treat values as byte
sequences: lengths count bytes, slices clamp their bounds to the length (with
`end < start` yielding empty), concatenation copies both inputs, equality
compares bytes, and `bytes_get` returns `0` out of bounds. `str_to_bytes` and
`str_from_bytes` reinterpret the same bytes under the other type without
validation. `bytes_utf8_check` returns `0` for valid UTF-8 and otherwise the
1-based index of the first byte of the first invalid sequence. Validation is
strict: overlong forms, surrogates, code points above `U+10FFFF`, and truncated
sequences are rejected.

Conversion compares primitive types by name and literals by value. An
operation with a non-literal argument stays neutral, and two neutral operations
are convertible when their operator and arguments are.

### 4.6 Actions

`IO` is an opaque type former. It has no constructors, no eliminator, and no
`run` operation in the language:

```text
Gamma |- A : Type u
--------------------
Gamma |- IO[A] : Type u

Gamma |- A : Type u    Gamma |- t <= A
--------------------------------------
Gamma |- IO::pure(t) : IO[A]

Gamma |- m <= IO[A]
Gamma |- k <= (x: A) -> IO[B]
x is not free in B
------------------------------------------
Gamma |- IO::bind(m, k) : IO[B]
```

The implicit type arguments of `IO::pure` and `IO::bind` are inferred; the
kernel rules above show the fully applied form. The result type of `IO::bind`
may not depend on the value produced by the first action, which is what lets
the two implicit type arguments be solved from the expected type.

There are **no computation rules**. `IO::pure(t)` and `IO::bind(m, k)` are
canonical values of type `IO[A]`, compared structurally: `IO::pure(t)` with
`IO::pure(t')` when `t` and `t'` are convertible, and `IO::bind(m, k)` with
`IO::bind(m', k')` when the components are convertible. `eval` never executes
an action, so evaluating an `IO` term cannot perform a side effect.

Canonicity is therefore stated only for types other than `IO`: a closed value
of an enum, primitive, function, or equality type is canonical, while a closed
`IO[A]` value may be `IO::pure`, `IO::bind`, or an opaque host action introduced
by an `extern` declaration. The program entry point, outside the kernel,
interprets `main`'s action once; that interpretation is not part of typing.

#### Extern calls

An `extern` declaration registers a closed type. It is not a global constant
and has no value:

```text
extern(ns.name) = (import, (x1: A1) -> ... -> (xn: An) -> IO[T])
Gamma |- a1 <= A1    ...    Gamma |- an <= An
----------------------------------------------
Gamma |- ns.name(a1, ..., an) : IO[T]
```

Only the saturated call form is a term. The kernel re-checks the arguments
against the stored telescope, requires the result to be `IO[T]`, and evaluates
the call to `Action::Extern { name, import, args }`. There is no computation
rule. Host actions compare by import string and argument conversion, and the
kernel never executes one. Import strings and declared types are validated
against the compiler's closed capability registry before elaboration finishes.

## 5. Positivity and enum well-formedness

The kernel re-validates every enum from its stored telescope. These checks are
authoritative, not cosmetic:

1. **Strict positivity.** A constructor field may contain `E` only as a direct
   argument of the field type, not to the left of an arrow, inside an
   application head, or nested inside another inductive. Nested inductives are
   rejected.
2. **Result indices.** A constructor result index may not mention `E` at all.
   This is conservative: an occurrence in an index could otherwise hide an
   unsafe occurrence.
3. **Universe bounds.** For an enum sorted in `Type u`, every field type and
   every result index must have sort `<= u`. A `Prop`-sorted enum may have
   large fields, but may only be eliminated according to the singleton rule.
4. **Singleton elimination.** A `Prop` enum is eliminable into `Type` only if it
   is empty or has exactly one constructor and every field has sort `Prop`.
   Otherwise matches on it must return `Prop`.

If any of these checks fails, the program is rejected with a `kernel rejected
enum ...` error.

## 6. Equality

```text
Gamma |- A : Sort       Gamma |- x <= A       Gamma |- y <= A
-------------------------------------------------------------
Gamma |- Eq(A, x, y) : Prop

Gamma |- x <= A
----------------------------
Gamma |- Refl(x) : Eq(A, x, x)
```

`Eq` is a propositional equality. It is not built in as a rewrite rule. Surface
`match` on an equality proof elaborates to `J`.

### 6.1 J

```text
Gamma |- A : Sort
Gamma |- x <= A
Gamma |- y <= A
Gamma |- p : Eq(A, x, y)
Gamma |- m : (z: A) -> Sort
Gamma |- r : m(x)
---------------------------------------------------------
Gamma |- J(A, x, y, p, m, r) : m(y)
```

The kernel checks the motive is a function whose domain is `A`, checks the
`Refl` case at `x`, and returns the motive applied to `y`. The motive is applied
by evaluation; there is no textual replacement of `x` by `y`. This makes `J`
capture-avoiding even under binders.

Evaluation of `J` with a `Refl` proof returns the `Refl` case.

## 7. Match

A source match elaborates to a core `match` with an explicit **motive**: a
function from the scrutinee type to the result type. This is why matches can
depend on the scrutinee.

### 7.1 Motive

```text
Gamma |- s : E(params)
Gamma, z: E(params) |- m : Sort
```

The motive's domain must be convertible to the scrutinee type. When the expected
result type is known, the elaborate step abstracts the scrutinee term out of it;
when it is not known, the result type is inferred from the branches. The kernel
only sees the resulting motive and re-checks its domain.

### 7.2 Branch checking and index refinement

For each constructor `Ci` of `E`, let

```text
Ci : (params) -> (fields) -> E(indices)
```

Given a scrutinee type `E(s*)`, the kernel first unifies each `index` against the
corresponding `s*`. Refinement is deliberately first-order:

- The flexible variables are the surrounding context variables whose types can
  occur in an index (everything except `Prop`-typed evidence and equality
  proofs) together with the constructor's fields.
- A flexible variable may be solved by any index term, including one that
  mentions constructor fields. For example, matching `IxVec[A, n]` against
  `Vcons` solves the context index `n := Succ(m)`.
- A constructor clash (`Zero` against `Succ(n)`, two different constructors, or
  two different enum names) means the branch is **impossible**.
- Any equation that is neither already definitionally equal nor a solvable
  flexible variable is **stuck**, and the match is rejected with an error.

Solutions are then flattened: a solution may mention another solved variable,
so chains are resolved until every value is expressed in unsolved variables
only. A cycle, or an equation that would solve a variable with a term containing
itself, is **stuck**; the branch is refused rather than guessed. This is the
occurs check.

Every solution must also inhabit the variable's declared type in the extended
context, after applying the other solutions. This is the soundness gate: a
branch may assume the equation only because it holds for every value the branch
can match. Finally, the refined constructor result must be convertible to the
refined scrutinee type.

For a possible branch, fields are bound in telescope order. Let `theta` be the
solutions for solved context variables and fields.

1. Push each field with its refined type `A[theta]`.
2. Form `Ci(params, fields)` where a solved field uses its solution and an
   unsolved field uses the freshly bound variable.
3. Check the branch body against `m(Ci(...))[theta]` in a context where every
   local type has `theta` applied and the evaluation environment maps each
   solved variable to its solution.

The branch body keeps the same de Bruijn layout. Only the stored local types and
the evaluation environment are refined, so a variable can be known to equal a
constructor field without rewriting the term.

The elaborator performs the same refinement (`check::refine_ctor`) so that the
surface branch is elaborated in the refined context. It additionally replaces
every solved branch-field variable in the body by its solution.

An impossible branch has no reachable value. The kernel does **not** check its
body. The branch is stored with `impossible: True`, and evaluation and code
generation never select it. A user may omit the arm entirely; if an arm is
written, its body is ignored. Writing an arm for a *reachable* constructor is
mandatory.

### 7.3 Exhaustiveness

`match` must contain a branch for every constructor whose result indices can
unify with the scrutinee type. Exactly one branch per constructor is stored, in
constructor order. If a constructor is reachable and its arm is missing, the
match is rejected as non-exhaustive.

Refinement is still first-order and conservative. A context index is refined
only when the equations determine it: matching `IxVec[A, n]` works because the
branches force `n := Zero` and `n := Succ(m)`. An index whose head is stuck, for
example `IxVec[A, pred(n)]` where `pred` is an ordinary recursive function, cannot
be related to `Zero` or `Succ(...)`, so the match is rejected. `Prop`-typed
evidence is never solved, because it cannot occur in an index and solving it
would amount to proof search.

Surface nested patterns and several arms for one constructor are elaborated
into nested core matches. Each nested match has its own motive and is checked by
the rules above; the core calculus is unchanged.

## 8. Termination

All functions are total. A definition passes the termination checker only when:

1. every occurrence of the recursive name is the head of a fully applied spine
   of exactly its arity arguments; and
2. every recursive call is structurally decreasing in one fixed parameter
   position.

"Structurally decreasing" means the corresponding argument is a strict
subterm of the original parameter, as tracked through constructor-field
binders. An occurrence of the recursive name as a value, in a lambda, or under
a non-head application is rejected. This rules out recursion through escaped
closures.

There is no mutual recursion and no well-founded recursion in Stage 0.

## 9. Conversion

`conv` is definitional equality on forced values. It is exact:

- `Type u = Type v` iff `u = v`; `Prop = Prop`.
- Pi types compare domains and codomains under a fresh variable; binder names
  and the `implicit` metadata flag are ignored.
- Lambdas compare extensionally.
- Enums and constructors compare name, tag, and arguments exactly.
- Equality types compare all three components.
- `IO` types compare their parameter. Actions compare structurally: `pure`
  with `pure` and `bind` with `bind`, componentwise.
- Neutrals compare structurally.
- A global body may unfold only after it has been sealed as checked.

`conv_ty` additionally allows `Type u <= Type v` for `u <= v` and keeps Pi
domains exact while allowing cumulative codomains. Cumulativity never weakens
the equality used for indices, so it cannot be used to manufacture an index
equation.

## 10. Evaluation and erasure

Evaluation is normalisation by evaluation. `quote` is its inverse at a given
level. A `match` reduces only when the scrutinee is a constructor; otherwise it
is a neutral. An impossible branch is never selected. `J` reduces only when its
proof is `Refl`. `IO` terms evaluate to action values but never run: execution
belongs to the entry point.

Type-level terms, proofs, and equality witnesses are erased by the backend.
Runtime values are heap-allocated constructor blocks and closures. Erasure is
not trusted for typing: the kernel checks the full dependent term before any
erasure happens.

## 11. Trust boundary

Trusted (must be audited):

- the core term representation and de Bruijn operations;
- `eval`, `force`, and `quote`;
- `conv` and `conv_ty`;
- primitive operation semantics (`PrimOp::apply`);
- the type checker and match refinement in `check.rs`;
- positivity and enum re-validation;
- the structural termination checker;
- the `IO` formation, introduction, and conversion rules.

Untrusted (bugs cause rejection or wrong code generation, not a false proof):

- lexer, parser, surface AST;
- elaborator, implicit-argument insertion, index inference, and surface `J`
  construction;
- surface `let`, `=`, `==`/`!=`, ascription, and infix operators;
- the `nat_*` prelude functions. They are ordinary checked Neo code, not
  primitives;
- pretty printer and REPL;
- action execution in the interpreter and in generated components;
- WASM code generation;
- the CLI.

The untrusted elaborator is still expected to emit core terms the kernel
accepts. The kernel re-checks every committed function and every enum from the
stored data, so a mismatch is detected rather than trusted.

## 12. Known limits

These are deliberate Stage 0 limits, not soundness holes:

- Index refinement is first-order: a stuck or compound scrutinee index is
  rejected rather than solved by proof search (see section 7.3).
- No mutual or nested inductives, no higher inductive types.
- No proof irrelevance in conversion. Two different proofs of the same
  proposition are not automatically convertible.
- `IO` is uneliminable inside the language: there is no `run`, no `IO` in
  indices, and no user-defined effects. There is one world and no effect rows.
- No general well-founded recursion; only structural recursion.
- No universe polymorphism: `Type u` levels are concrete.
- `U32` is eliminated only by its fixed operations; there is no general
  recursor over machine words and no `Nat`/`U32` conversion.
- `String` and `Bytes` are eliminated only by their fixed operations. `String`
  is expected to contain UTF-8, but the kernel does not validate it; string
  slicing is byte-based.
- `Nat` arithmetic is unary and is intended for proofs and small indices; use
  `U32` for machine-sized computation.
- Large elimination from `Prop` is only allowed under singleton elimination.
- `Prop -> Prop` families are conservatively sorted in `Type 0`.

Future compiler-correctness work should target a proof-producing translation to
a small core IR, with the kernel above as the trust anchor. Proving the WASM
backend correct is a separate, larger obligation.

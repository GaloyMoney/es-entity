# Creusot contracts for errlanes

errlanes carries contracts for the [Creusot](https://github.com/creusot-rs/creusot)
verifier (v0.16.0). They let a crate that uses errlanes prove, for every input,
which lane a failure ends in and which rejection it carries, across `?`,
`.lift()`, `narrow_rejected()` and the other conversions.

Nothing here affects a normal build. `cfg(creusot)` is set only by
`cargo creusot`; without it every contract attribute disappears and
`creusot-std` is not compiled or linked.

## What a contract says

A contract speaks about the **lane** of a value and, in the `Rejected` lane,
about the **rejection**. It never speaks about the payload of a fault: `Denied`,
`Transient` and `Fatal` hold private fields and boxed errors.

Examples of what is stated:

- A bare rejection enters the lanes as `Rejected` (`Classify`, `IntoLanes`).
- `?` into a `Fail` keeps a rejection in `Rejected`, lifted through `Lift`, and
  keeps a fault in its lane.
- `?` between profiles (`Fail<R, lanes!(Fatal)>` into
  `Fail<R, lanes!(Transient, Fatal)>`) leaves the rejection unchanged and keeps
  each fault in its lane.
- `.lift()`: a mapped rejection stays `Rejected`, an unmapped one becomes
  `Fatal`, a fault never becomes a rejection.
- `narrow_rejected()`: a rejection becomes `Fatal`; faults keep their lane.
- `narrow_transient()` / `narrow_denied()`: that lane becomes `Fatal`; the
  others are unchanged.
- `rejected()`, `map_rejected()`, `into_fault()`, `into_fail()`, `classify()`,
  `narrow_rejected_with()`.

## Proved and assumed

Creusot proves a contract against the function body unless the item is marked
`#[trusted]`, in which case the contract is assumed. **No contract written in
errlanes is assumed:** every item that carries one is proved, and every
`#[trusted]` item carries none.

That includes the contracts Creusot's own specification puts on every
`PartialEq` and `Ord` implementation. For `Level`, `CodeInfo`, `Lane`,
`TransientKind` and `FatalKind`, `eq` comes from Creusot's `PartialEq` derive
under `cfg(creusot)` and is proved against the logical models in
`creusot_models.rs`; a normal build uses the standard derive. `Ord` for `Level`
is written by hand, the same code in every build, and proved. `Hash` for these
types is written out under `cfg(creusot)` and trusted, because Creusot has no
specification for it.

`errlanes/tests/creusot_trust.rs` keeps it that way. It runs in the ordinary
test suite and fails if a `#[trusted]` item carries an `ensures` or `requires`,
or if a `#[trusted]` module contains one. The derive applies the same rule to
the code it generates. If Creusot cannot prove a contract, the choice is to
change the code or the contract until it can, or to drop the contract; marking
it trusted is not available.

| Module | Status |
|---|---|
| `carrier` | Proved: every `IntoLanes` impl, `?` into `Fault` and `Fail` (including the shared bodies `fail_absorb` and `fail_into_fault`), and all 19 profile-widening conversions for both carriers. The formatting and recording helpers on `LaneRef` are trusted and carry no contract. |
| `classify` | Proved. |
| `result_ext` | Proved: the `narrow_rejected` and `narrow_denied` engines, `own_fault`, `own_fail`, and the `ResultExt` methods `narrow_rejected`, `narrow_transient`, `narrow_denied`, `rejected`, `narrow_rejected_with`, `map_rejected`, `into_fault`, `into_fail` and `classify`. Their bodies are a `match` rather than `Result::map_err`, for which Creusot has no specification. `map_rejected` and `narrow_rejected_with` require the precondition of the caller's closure. `ResultExt::lift` is proved too. `record` is trusted and carries no contract. |
| `fail` | Proved: the `Lift` blanket, `Fail::lift`, `lift_with`, `map_rejected`, `rejected`, `narrow_transient`, `narrow_denied`, `narrow_rejected` and `into_fault`, for `Fail` and `Fault`. `map_rejected` and `lift_with` require the precondition of the caller's closure. The two `Display::fmt` methods are trusted and carry no contract. |
| `reshape` | Verified. It holds only type-level definitions, so there is nothing to prove. |
| `catalogue` | Verified: `Level` (`eq`, `cmp`, `partial_cmp`, `as_str`) and `CodeInfo` (`eq`). The five const helpers in `__catalogue` are trusted and carry no contract: they run only during constant evaluation, where a panic is a compile error, and a loop invariant cannot be written in a `const fn`. |
| `lane` | Verified, except for 16 trusted functions without contracts: `from_sqlstate` (matches on string literals), the constructors that store a `dyn Error` (`with_source`, `from_boxed`), the builders that take `impl Into<Cow<str>>` (`with_context`, `with_object`, `with_action`, `invariant`), `Denied::context`, and the `Display::fmt` methods that use `write!`. Creusot has no specification for any of these. |
| `dynamic`, `profile` | Trusted, with no contracts. `profile` has to be: Creusot rejects `LaneProfile` as a recursive trait (its associated types are bounded by `LaneProfile`). `dynamic` walks `dyn Error` chains through `source` and `downcast_ref`, for which Creusot has no specification. |
| `record`, `sqlx`, `serde_json`, `reqwest` | Behind cargo features that `cargo creusot` does not enable, so they are not part of the run at all. The `trusted` marker only matters if someone enables the features: `sqlx` and `record` then fail to translate (a forbidden `dyn` type; `tracing` types without a model), and `serde_json` and `reqwest` call foreign functions that have no Creusot specification. |

The bounds that say a source's lanes fit the destination's profile are written
`M::Denied: From<L::Denied>` (and likewise for `Transient` and `Fatal`), not
`L::Denied: Into<M::Denied>`. The two accept the same lane types, but Creusot
knows the contract of `From::from` on a generic type and not that of
`Into::into`, so only the `From` form lets it prove the conversions.

`creusot_models.rs` gives `Level`, `Lane`, `TransientKind`, `FatalKind` and
`CodeInfo` a logical model, which their `PartialEq` / `Ord` are proved against,
holds their `Hash` for the Creusot build, and provides proved `Debug` impls for
the >=5-variant unit enums (`Level`, `TransientKind`, `FatalKind`) where
`nightly-2026-10-26`'s `#[derive(Debug)]` lowers to a packed string-table
helper without a Creusot specification.

The `lanes!` macro lives in `lanes_macro.rs`, outside `profile`: an attribute
macro on a module makes a `#[macro_export]` macro inside it unreachable through
`crate::`.

## Running it

```sh
make creusot-prove    # search for proofs, updating why3find.proofs/
make creusot-replay   # check the committed proofs only
```

Both enter the `creusot` dev shell and run `cargo creusot`. `creusot-prove`
passes a short time budget (200 ms) so that the prover splits a large goal into
small ones instead of recording one slow proof. That matters for replay: a
recorded proof is replayed with a time limit derived from its own time and
from `time` in `why3find.json`, and a proof recorded near its limit fails on a
slower machine. `time` is 10 s, which gives every proof at least 2.5 s.

`cargo creusot` works on the packages listed under
`[workspace.metadata.creusot] default-members` in the root `Cargo.toml`:
`errlanes` and the two consumer test crates. The rest of the workspace is not
touched.

Files at the repository root:

- `why3find.json`: prover configuration. Alt-Ergo is the only prover: it
  closes every goal, and a single prover keeps the check quick and the same on
  every machine. The `profile` entry records how fast the machine that wrote
  the proofs was, so another machine can scale the time limits.
- `why3find.proofs/`: one certificate per proved function, committed. A full
  run rewrites some of them; `--replay` does not.
- `verif/`, `_creusot_erasure/`, `.why3find/`, `target/creusot/`: generated,
  ignored.

To see the failing goals of an unproved function:

```sh
nix develop .#creusot -c cargo creusot --why3find-arg=-X
```

`cargo creusot` rewrites `Cargo.lock` (it replaces `creusot-std` with its own
copy). Restore it with `git checkout Cargo.lock` before committing.

`nix flake check` runs the `errlanes-creusot` check, which replays the
committed proofs, so CI fails if a change breaks a contract or leaves a
certificate out of date. The check builds from the vendored lockfile with no
network access and writes only inside its build directory. After changing a
contract, or code a contract is proved against, run `make creusot-prove` and
commit the updated `why3find.proofs/`.

## Using the contracts from another crate

The consumer test crates under `errlanes/tests/creusot/` are a working example:
`lower` returns a rejection from a contract-carrying function, and `upper`
propagates it through `derive(Lift)`, `compose`, `#[rejection(from)]`, `Fail`,
`.lift()`, `narrow_rejected()`, a partial lift and lane widening.

1. Depend on `creusot-std` for verification only:

   ```toml
   [target.'cfg(creusot)'.dependencies]
   creusot-std = "0.16.0"

   [lints.rust]
   unexpected_cfgs = { level = "warn", check-cfg = ['cfg(creusot)'] }
   ```

2. Write contracts as `#[cfg_attr(creusot, ensures(...))]`, and import the
   macros by name behind `#[cfg(creusot)]`:

   ```rust
   #[cfg(creusot)]
   use creusot_std::macros::ensures;

   #[cfg_attr(creusot, ensures(match result {
       Ok(t) => t.value@ == a.value@ + b.value@,
       Err(Fail::Rejected(UpperRejection::SumOverflow)) => a.value@ + b.value@ > u128::MAX@,
       Err(_) => false,
   }))]
   pub fn total(a: Tagged, b: Tagged) -> Result<Tagged, Fail<UpperRejection, lanes!(Fatal)>> {
       Ok(checked_add(a, b)?)
   }
   ```

3. Opt each rejection type into contracts:

   ```rust
   #[derive(Debug, errlanes::Rejection, errlanes::Lift)]
   #[rejection(creusot)]
   #[lift(LowerRejection)]
   pub enum UpperRejection { /* ... */ }
   ```

   `#[rejection(creusot)]` makes the derives emit, behind `cfg(creusot)`:

   - a contract on each generated `From` (total lift, `compose`) and `Lift`
     (partial lift) whose arms only move a case into a variant. The contract
     restates the generated `match`, so a caller knows which variant comes out.
     Creusot proves it against the generated body. Arms that use `when`,
     `into`, `with`, `field` or a braced leaf get no contract.
   - a contract on the `From` that `#[rejection(from)]` generates, on a
     variant or on a struct: the result is the payload wrapped in that variant
     (or struct). After `?` or `.into()` a caller knows which variant it holds;
     see `sum_from` in `errlanes/tests/creusot/upper/src/lib.rs`.
   - a contract on the generated `Rejection::code` and `level` (and on the
     per-variant `RejectionMetadata::field_code` / `field_level` they are
     built from), proved against the generated `match`. A variant with its own
     code states it: `result == UpperRejectionCode::Disabled`,
     `result == Level::Warn`. A variant that takes its code from another
     rejection (`delegate`, a lifted or composed case) states that the result
     is what the source's function returns, wrapped in the variant, so the
     source's contract carries through. A caller can then prove which code a
     failure reports and at which level it is logged; see
     `errlanes/tests/creusot/upper/src/codes.rs`. The code's conversion to
     `&'static str` is verified but has no contract: Creusot does not accept a
     string literal in a specification.
   - a logical model for the generated `*Code` enum, and Creusot's own
     `PartialEq` derive on it in place of the standard one, so its `eq` is
     proved against the contract Creusot's `PartialEq` requires;
   - `#[trusted]` on the generated items Creusot cannot translate or has no
     specification for: the code catalogue consts, `Display`, `Error`, and
     `Hash` on the code enum. None of them carries a contract, so nothing is
     assumed about them.

   The module that holds the type needs no `#[trusted]`. A normal build gets
   the same code with or without the opt-in.

   It is opt-in because the generated code names `::creusot_std`, which only a
   crate that depends on it can resolve.

4. Creusot does not support `async fn`. Keep IO in an async shell (in a trusted
   module) and pass its results to a synchronous function that carries the
   contract. `errlanes/tests/creusot/upper/src/service.rs` shows the shape.

## Limits

- The proofs rest on Creusot, Why3 and Alt-Ergo being sound, on Creusot's own
  specifications of the standard library, and on the logical models in
  `creusot_models.rs`. Trusted code is not checked for panics or overflow.
- `Cargo.lock` lists `creusot-std` and `creusot-std-proc` (LGPL-2.1-or-later)
  for errlanes and for every crate that depends on it, because a lockfile
  covers every target. They are never compiled outside `cargo creusot`.
  `cargo deny` with a `[graph] targets` list does not see them.
- `creusot-std` in `errlanes/Cargo.toml`, the `creusot` flake input and the
  consumer's `creusot-std` must be the same version.
- Not covered: `Classify` wrappers for foreign errors (`derive(Classify)`),
  `retry`, `record`, and anything `async`.

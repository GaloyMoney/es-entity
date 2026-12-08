//! The rejection types of level 2. Creusot proves the contracts that
//! `#[rejection(creusot)]` puts on the generated conversions, and on the
//! generated `code` and `level`, against the generated `match`.

use errlanes_creusot_lower::{LowerRejection, LowerRejectionSchema};

/// An explicit, total mapping: `derive(Lift)` generates `From<LowerRejection>`.
#[derive(Debug, errlanes::Rejection, errlanes::Lift)]
#[rejection(creusot)]
#[lift(LowerRejection)]
pub enum UpperRejection {
    #[lift(LowerRejection::Overflow)]
    SumOverflow,
    #[lift(LowerRejection::TagMismatch)]
    WrongTag,
    #[rejection(code = "UPPER_DISABLED")]
    Disabled,
}

/// A composed family: every `LowerRejection` case is imported as `Lower*`.
#[errlanes::compose(LowerRejection as Lower)]
#[derive(Debug)]
#[rejection(creusot)]
pub enum ComposedRejection {
    #[rejection(code = "COMPOSED_PAUSED")]
    Paused,
}

/// A `delegate` variant, which takes its code and level from the rejection it
/// wraps, next to a variant with a payload and a level of its own.
#[derive(Debug, errlanes::Rejection)]
#[rejection(creusot)]
pub enum WrapperRejection {
    #[rejection(delegate)]
    Upper(UpperRejection),
    #[rejection(code = "WRAPPER_OVER_LIMIT", level = "error")]
    OverLimit { limit: u128 },
}

/// A rejection struct: one outcome, one code.
#[derive(Debug, errlanes::Rejection)]
#[rejection(creusot, code = "UPPER_HALTED", level = "info")]
pub struct Halted;

/// A partial mapping: only `Overflow` has a case here, so `derive(Lift)`
/// generates `Lift<LowerRejection>` with `Unmapped = LowerRejection`.
#[derive(Debug, errlanes::Rejection, errlanes::Lift)]
#[rejection(creusot)]
#[lift(LowerRejection, unhandled = fatal)]
pub enum PartialRejection {
    #[lift(LowerRejection::Overflow)]
    Overflow,
}

/// Wrapping variants with `from`: the derive generates `From<LowerRejection>`
/// and `From<Halted>`, each with a contract that names the variant it builds.
/// Each also gets a `ClassifyFrom` bridge, concrete in the payload type,
/// under the same contract.
#[derive(Debug, errlanes::Rejection)]
#[rejection(creusot)]
pub enum FromRejection {
    #[rejection(delegate, from)]
    Lower(LowerRejection),
    #[rejection(delegate, from)]
    Halted(Halted),
}

/// A newtype over the union above. `from` on a *struct* gives a `From` as
/// before and a `ClassifyFrom` bridge that is *generic* in the source, so
/// `.classify::<Wrapped>()` reaches every leaf the union accepts. Its
/// contract has a hop to account for, so it quantifies over what the
/// payload type's own `From` promises; Creusot proves that against the body.
#[derive(Debug, errlanes::Rejection)]
#[rejection(creusot, code = "UPPER_WRAPPED", from)]
pub struct Wrapped(FromRejection);

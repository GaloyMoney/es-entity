//! The rejection types of level 2. Creusot proves the contracts that
//! `#[rejection(creusot)]` puts on the generated conversions, and on the
//! generated `code` and `level`, against the generated `match`.

use errlanes_creusot_money::{MoneyRejection, MoneyRejectionSchema};

/// An explicit, total mapping: `derive(Lift)` generates `From<MoneyRejection>`.
#[derive(Debug, errlanes::Rejection, errlanes::Lift)]
#[rejection(creusot)]
#[lift(MoneyRejection)]
pub enum FacilityRejection {
    #[lift(MoneyRejection::Overflow)]
    TotalOverflow,
    #[lift(MoneyRejection::CurrencyMismatch)]
    WrongCurrency,
    #[rejection(code = "FACILITY_CLOSED")]
    Closed,
}

/// A composed family: every `MoneyRejection` case is imported as `Money*`.
#[errlanes::compose(MoneyRejection as Money)]
#[derive(Debug)]
#[rejection(creusot)]
pub enum LedgerRejection {
    #[rejection(code = "LEDGER_FROZEN")]
    Frozen,
}

/// A `delegate` variant, which takes its code and level from the rejection it
/// wraps, next to a variant with a payload and a level of its own.
#[derive(Debug, errlanes::Rejection)]
#[rejection(creusot)]
pub enum BookingRejection {
    #[rejection(delegate)]
    Facility(FacilityRejection),
    #[rejection(code = "BOOKING_OVER_LIMIT", level = "error")]
    OverLimit { limit: u128 },
}

/// A rejection struct: one outcome, one code.
#[derive(Debug, errlanes::Rejection)]
#[rejection(creusot, code = "FACILITY_SUSPENDED", level = "info")]
pub struct Suspended;

/// A partial mapping: only `Overflow` has a case here, so `derive(Lift)`
/// generates `Lift<MoneyRejection>` with `Unmapped = MoneyRejection`.
#[derive(Debug, errlanes::Rejection, errlanes::Lift)]
#[rejection(creusot)]
#[lift(MoneyRejection, unhandled = fatal)]
pub enum LimitRejection {
    #[lift(MoneyRejection::Overflow)]
    Overflow,
}

//! The rejection types of level 2. As in level 1, the module is `#[trusted]`
//! for Creusot (on the `mod` item in `lib.rs`), so the contracts that
//! `#[rejection(creusot)]` puts on the generated conversions are assumed here.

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

/// A partial mapping: only `Overflow` has a case here, so `derive(Lift)`
/// generates `Lift<MoneyRejection>` with `Unmapped = MoneyRejection`.
#[derive(Debug, errlanes::Rejection, errlanes::Lift)]
#[rejection(creusot)]
#[lift(MoneyRejection, unhandled = fatal)]
pub enum LimitRejection {
    #[lift(MoneyRejection::Overflow)]
    Overflow,
}

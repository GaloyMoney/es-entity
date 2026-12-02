//! The rejection type, in its own module so that the module can be marked
//! `#[trusted]` for Creusot (on the `mod` item in `lib.rs`): Creusot cannot
//! translate everything `errlanes::Rejection` generates. See
//! `errlanes/VERIFICATION.md`.

#[derive(Debug, errlanes::Rejection)]
#[rejection(creusot)]
pub enum MoneyRejection {
    #[rejection(code = "MONEY_OVERFLOW")]
    Overflow,
    #[rejection(code = "MONEY_CURRENCY_MISMATCH")]
    CurrencyMismatch,
}

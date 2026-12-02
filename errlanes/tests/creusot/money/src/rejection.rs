//! The rejection type. `#[rejection(creusot)]` makes the derive mark the
//! generated items Creusot cannot translate as trusted itself, so this module
//! is verified like any other. See `errlanes/VERIFICATION.md`.

#[derive(Debug, errlanes::Rejection)]
#[rejection(creusot)]
pub enum MoneyRejection {
    #[rejection(code = "MONEY_OVERFLOW")]
    Overflow,
    #[rejection(code = "MONEY_CURRENCY_MISMATCH")]
    CurrencyMismatch,
}

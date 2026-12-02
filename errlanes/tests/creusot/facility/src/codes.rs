//! Contracts over the code and level of a rejection. `#[rejection(creusot)]`
//! puts a contract on the generated `Rejection::code` and `level`, so a caller
//! can prove which code a failure reports and at which level it is logged.

#[cfg(creusot)]
use creusot_std::macros::ensures;
use errlanes::{Level, Rejection};
use errlanes_creusot_money::Money;
// Named only in a contract and in the tests.
#[cfg(any(creusot, test))]
use errlanes_creusot_money::MoneyRejectionCode;

use crate::{
    BookingRejection, BookingRejectionCode, FacilityRejection, FacilityRejectionCode,
    LedgerRejection, Suspended, SuspendedCode, post, total_due,
};

/// C1: the code of every way `total_due` fails. `TotalOverflow` and
/// `WrongCurrency` forward to the code of the `MoneyRejection` they lift.
#[cfg_attr(creusot, ensures(match result {
    None => open && principal.units@ + interest.units@ <= u128::MAX@,
    Some(FacilityRejectionCode::Closed) => !open,
    Some(FacilityRejectionCode::WrongCurrency(c)) => c == MoneyRejectionCode::CurrencyMismatch
        && open && principal.currency != interest.currency,
    Some(FacilityRejectionCode::TotalOverflow(c)) => c == MoneyRejectionCode::Overflow
        && open && principal.currency == interest.currency
        && principal.units@ + interest.units@ > u128::MAX@,
}))]
pub fn total_due_code(
    open: bool,
    principal: Money,
    interest: Money,
) -> Option<FacilityRejectionCode> {
    match total_due(open, principal, interest) {
        Ok(_) => None,
        Err(rejection) => Some(rejection.code()),
    }
}

/// C2: no rejection of `post` is logged above `Warn`, including the cases
/// `compose` imports from `MoneyRejection`.
#[cfg_attr(creusot, ensures(match result {
    None => !frozen,
    Some(level) => level == Level::Warn,
}))]
pub fn post_level(frozen: bool, a: Money, b: Money) -> Option<Level> {
    match post(frozen, a, b) {
        Ok(_) => None,
        Err(rejection) => Some(LedgerRejection::level(&rejection)),
    }
}

/// C3: a `delegate` variant reports the code and level of the rejection it
/// wraps, and a variant with a payload and its own level reports those.
#[cfg_attr(creusot, ensures(match result.0 {
    BookingRejectionCode::Facility(c) => c == FacilityRejectionCode::Closed
        && limit@ == 0 && result.1 == Level::Warn,
    BookingRejectionCode::OverLimit => limit@ > 0 && result.1 == Level::Error,
}))]
pub fn booking_code(limit: u128) -> (BookingRejectionCode, Level) {
    let rejection = if limit == 0 {
        BookingRejection::Facility(FacilityRejection::Closed)
    } else {
        BookingRejection::OverLimit { limit }
    };
    (rejection.code(), rejection.level())
}

/// C4: a rejection struct has one code and one level.
#[cfg_attr(creusot, ensures(result.0 == SuspendedCode::Suspended && result.1 == Level::Info))]
pub fn suspended_code() -> (SuspendedCode, Level) {
    let rejection = Suspended;
    (rejection.code(), rejection.level())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd(units: u128) -> Money {
        Money { units, currency: 1 }
    }

    #[test]
    fn codes_and_levels() {
        assert_eq!(total_due_code(true, usd(1), usd(2)), None);
        assert_eq!(
            total_due_code(false, usd(1), usd(2)),
            Some(FacilityRejectionCode::Closed)
        );
        assert_eq!(
            total_due_code(true, usd(u128::MAX), usd(1)),
            Some(FacilityRejectionCode::TotalOverflow(
                MoneyRejectionCode::Overflow
            ))
        );
        assert_eq!(post_level(true, usd(1), usd(2)), Some(Level::Warn));
        assert_eq!(post_level(false, usd(u128::MAX), usd(1)), Some(Level::Warn));
        assert_eq!(
            booking_code(0),
            (
                BookingRejectionCode::Facility(FacilityRejectionCode::Closed),
                Level::Warn
            )
        );
        assert_eq!(
            booking_code(5),
            (BookingRejectionCode::OverLimit, Level::Error)
        );
        assert_eq!(suspended_code(), (SuspendedCode::Suspended, Level::Info));
    }
}

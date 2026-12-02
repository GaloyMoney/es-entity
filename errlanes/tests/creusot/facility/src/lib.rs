//! Level 2 of the Creusot consumer test: functions that propagate level 1's
//! `MoneyRejection` into their own rejection types through `derive(Lift)`,
//! `compose`, `Fail` and `.lift()`, with contracts that name the rejection on
//! both sides of each conversion. See `errlanes/VERIFICATION.md`.

#[cfg(creusot)]
use creusot_std::macros::ensures;
use errlanes::{Fail, ResultExt, lanes};
use errlanes_creusot_money::{Money, checked_add};

#[cfg_attr(creusot, creusot_std::macros::trusted)]
mod rejection;
pub use rejection::*;

mod lanes;
pub use lanes::*;

#[cfg_attr(creusot, creusot_std::macros::trusted)]
pub mod service;

/// R1: `?` through the `From` that `derive(Lift)` generates.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => open && t.units@ == principal.units@ + interest.units@,
    Err(FacilityRejection::Closed) => !open,
    Err(FacilityRejection::WrongCurrency) => open && principal.currency != interest.currency,
    Err(FacilityRejection::TotalOverflow) => open
        && principal.currency == interest.currency
        && principal.units@ + interest.units@ > u128::MAX@,
}))]
pub fn total_due(
    open: bool,
    principal: Money,
    interest: Money,
) -> Result<Money, FacilityRejection> {
    if !open {
        return Err(FacilityRejection::Closed);
    }
    Ok(checked_add(principal, interest)?)
}

/// R2: `?` through the `From` that `compose` generates.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => !frozen && t.units@ == a.units@ + b.units@,
    Err(LedgerRejection::Frozen) => frozen,
    Err(LedgerRejection::MoneyCurrencyMismatch) => !frozen && a.currency != b.currency,
    Err(LedgerRejection::MoneyOverflow) => !frozen
        && a.currency == b.currency
        && a.units@ + b.units@ > u128::MAX@,
}))]
pub fn post(frozen: bool, a: Money, b: Money) -> Result<Money, LedgerRejection> {
    if frozen {
        return Err(LedgerRejection::Frozen);
    }
    Ok(checked_add(a, b)?)
}

/// R3: `?` from a bare rejection into a `Fail`. The rejection stays in the
/// `Rejected` lane, lifted, and no fault can appear.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => open && t.units@ == principal.units@ + interest.units@,
    Err(Fail::Rejected(FacilityRejection::Closed)) => !open,
    Err(Fail::Rejected(FacilityRejection::WrongCurrency)) => open
        && principal.currency != interest.currency,
    Err(Fail::Rejected(FacilityRejection::TotalOverflow)) => open
        && principal.currency == interest.currency
        && principal.units@ + interest.units@ > u128::MAX@,
    Err(_) => false,
}))]
pub fn total_due_fail(
    open: bool,
    principal: Money,
    interest: Money,
) -> Result<Money, Fail<FacilityRejection, lanes!(Fatal)>> {
    if !open {
        return Err(Fail::Rejected(FacilityRejection::Closed));
    }
    Ok(checked_add(principal, interest)?)
}

/// R4: the same through `.lift()`. The lift is total here, so the `Fatal` lane
/// that `.lift()` enables is proved unreachable.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => open && t.units@ == principal.units@ + interest.units@,
    Err(Fail::Rejected(FacilityRejection::Closed)) => !open,
    Err(Fail::Rejected(FacilityRejection::WrongCurrency)) => open
        && principal.currency != interest.currency,
    Err(Fail::Rejected(FacilityRejection::TotalOverflow)) => open
        && principal.currency == interest.currency
        && principal.units@ + interest.units@ > u128::MAX@,
    Err(_) => false,
}))]
pub fn total_due_lift(
    open: bool,
    principal: Money,
    interest: Money,
) -> Result<Money, Fail<FacilityRejection, lanes!(Fatal)>> {
    if !open {
        return Err(Fail::Rejected(FacilityRejection::Closed));
    }
    checked_add(principal, interest).lift()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd(units: u128) -> Money {
        Money { units, currency: 1 }
    }

    fn eur(units: u128) -> Money {
        Money { units, currency: 2 }
    }

    #[test]
    fn derived_lift_and_compose() {
        assert_eq!(total_due(true, usd(1), usd(2)).unwrap().units, 3);
        assert!(matches!(
            total_due(false, usd(1), usd(2)),
            Err(FacilityRejection::Closed)
        ));
        let overflow = total_due(true, usd(u128::MAX), usd(1)).unwrap_err();
        assert!(matches!(overflow, FacilityRejection::TotalOverflow));
        // A plain lift arm forwards the source's code.
        assert_eq!(overflow.to_string(), "MONEY_OVERFLOW");
        assert!(matches!(
            total_due(true, usd(1), eur(1)),
            Err(FacilityRejection::WrongCurrency)
        ));

        assert!(matches!(
            post(true, usd(1), usd(2)),
            Err(LedgerRejection::Frozen)
        ));
        assert!(matches!(
            post(false, usd(u128::MAX), usd(1)),
            Err(LedgerRejection::MoneyOverflow)
        ));
        assert!(matches!(
            post(false, usd(1), eur(1)),
            Err(LedgerRejection::MoneyCurrencyMismatch)
        ));
    }

    #[test]
    fn into_fail_and_lift() {
        for f in [total_due_fail, total_due_lift] {
            assert_eq!(f(true, usd(1), usd(2)).unwrap().units, 3);
            assert!(matches!(
                f(false, usd(1), usd(2)),
                Err(Fail::Rejected(FacilityRejection::Closed))
            ));
            assert!(matches!(
                f(true, usd(u128::MAX), usd(1)),
                Err(Fail::Rejected(FacilityRejection::TotalOverflow))
            ));
            assert!(matches!(
                f(true, usd(1), eur(1)),
                Err(Fail::Rejected(FacilityRejection::WrongCurrency))
            ));
        }
    }
}

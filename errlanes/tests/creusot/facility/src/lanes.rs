//! Lane preservation: partial lifts, `narrow_rejected` and lane widening.
//! The contracts say which lane a failure is in and, in the `Rejected` lane,
//! which rejection; they say nothing about the payload of a fault.

#[cfg(creusot)]
use creusot_std::macros::ensures;
use errlanes::{Fail, Fault, ResultExt, lanes};
use errlanes_creusot_money::{Money, checked_add};

use crate::{FacilityRejection, LimitRejection, total_due_fail};

/// L1: a partial lift. The mapped case stays `Rejected`; the unmapped case
/// goes to `Fatal`, and nothing else can happen.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => a.currency == b.currency && t.units@ == a.units@ + b.units@,
    Err(Fail::Rejected(LimitRejection::Overflow)) => a.currency == b.currency
        && a.units@ + b.units@ > u128::MAX@,
    Err(Fail::Fatal(_)) => a.currency != b.currency,
    Err(_) => false,
}))]
pub fn add_within_limit(a: Money, b: Money) -> Result<Money, Fail<LimitRejection, lanes!(Fatal)>> {
    checked_add(a, b).lift()
}

/// L2: `narrow_rejected` on a bare rejection, then `?` into a `Fault`. Every
/// failure ends in `Fatal`.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => a.currency == b.currency && t.units@ == a.units@ + b.units@,
    Err(Fault::Fatal(_)) => a.currency != b.currency || a.units@ + b.units@ > u128::MAX@,
    Err(_) => false,
}))]
pub fn add_or_fatal(a: Money, b: Money) -> Result<Money, Fault<lanes!(Fatal)>> {
    Ok(checked_add(a, b).narrow_rejected()?)
}

/// L3: `narrow_rejected` on a `Fail`: the rejections become `Fatal`.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => open && t.units@ == principal.units@ + interest.units@,
    Err(Fault::Fatal(_)) => !open
        || principal.currency != interest.currency
        || principal.units@ + interest.units@ > u128::MAX@,
    Err(_) => false,
}))]
pub fn settle_or_fatal(
    open: bool,
    principal: Money,
    interest: Money,
) -> Result<Money, Fault<lanes!(Fatal)>> {
    total_due_fail(open, principal, interest).narrow_rejected()
}

/// L4: `?` widens the lane set. The rejection is unchanged and no `Transient`
/// or `Fatal` appears.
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
pub fn settle_wide(
    open: bool,
    principal: Money,
    interest: Money,
) -> Result<Money, Fail<FacilityRejection, lanes!(Transient, Fatal)>> {
    Ok(total_due_fail(open, principal, interest)?)
}

/// L5: the shape of a service function. `loaded` stands for the result of an
/// IO step. A fault from it keeps its lane; otherwise the only failures are
/// the two rejections of the addition.
#[cfg_attr(creusot, ensures(match loaded {
    Ok(p) => match result {
        Ok(t) => p.currency == interest.currency && t.units@ == p.units@ + interest.units@,
        Err(Fail::Rejected(FacilityRejection::WrongCurrency)) => p.currency != interest.currency,
        Err(Fail::Rejected(FacilityRejection::TotalOverflow)) => p.currency == interest.currency
            && p.units@ + interest.units@ > u128::MAX@,
        Err(_) => false,
    },
    Err(Fault::Transient(_)) => match result {
        Err(Fail::Transient(_)) => true,
        _ => false,
    },
    Err(Fault::Fatal(_)) => match result {
        Err(Fail::Fatal(_)) => true,
        _ => false,
    },
    Err(_) => false,
}))]
pub fn accrue(
    loaded: Result<Money, Fault<lanes!(Transient, Fatal)>>,
    interest: Money,
) -> Result<Money, Fail<FacilityRejection, lanes!(Transient, Fatal)>> {
    let principal = loaded?;
    Ok(checked_add(principal, interest)?)
}

#[cfg(test)]
mod tests {
    use errlanes::{Transient, TransientKind};

    use super::*;

    fn usd(units: u128) -> Money {
        Money { units, currency: 1 }
    }

    fn eur(units: u128) -> Money {
        Money { units, currency: 2 }
    }

    #[test]
    fn partial_lift_and_narrowing() {
        assert_eq!(add_within_limit(usd(1), usd(2)).unwrap().units, 3);
        assert!(matches!(
            add_within_limit(usd(u128::MAX), usd(1)),
            Err(Fail::Rejected(LimitRejection::Overflow))
        ));
        assert!(matches!(
            add_within_limit(usd(1), eur(1)),
            Err(Fail::Fatal(_))
        ));

        assert_eq!(add_or_fatal(usd(1), usd(2)).unwrap().units, 3);
        assert!(matches!(
            add_or_fatal(usd(u128::MAX), usd(1)),
            Err(Fault::Fatal(_))
        ));
        assert!(matches!(
            settle_or_fatal(false, usd(1), usd(2)),
            Err(Fault::Fatal(_))
        ));
    }

    #[test]
    fn widening_and_fault_passthrough() {
        assert!(matches!(
            settle_wide(false, usd(1), usd(2)),
            Err(Fail::Rejected(FacilityRejection::Closed))
        ));

        assert_eq!(accrue(Ok(usd(1)), usd(2)).unwrap().units, 3);
        assert!(matches!(
            accrue(Ok(usd(1)), eur(2)),
            Err(Fail::Rejected(FacilityRejection::WrongCurrency))
        ));
        let deadlock = Fault::Transient(Transient::new(TransientKind::Deadlock));
        assert!(matches!(
            accrue(Err(deadlock), usd(2)),
            Err(Fail::Transient(_))
        ));
    }
}

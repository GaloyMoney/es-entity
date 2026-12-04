//! Lane preservation: partial lifts, `narrow_rejected` and lane widening.
//! The contracts say which lane a failure is in and, in the `Rejected` lane,
//! which rejection; they say nothing about the payload of a fault.

#[cfg(creusot)]
use creusot_std::macros::ensures;
use errlanes::{Fail, Fault, ResultExt, lanes};
use errlanes_creusot_lower::{Tagged, checked_add};

use crate::{PartialRejection, UpperRejection, sum_fail};

/// L1: a partial lift. The mapped case stays `Rejected`; the unmapped case
/// goes to `Fatal`, and nothing else can happen.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => a.tag == b.tag && t.value@ == a.value@ + b.value@,
    Err(Fail::Rejected(PartialRejection::Overflow)) => a.tag == b.tag
        && a.value@ + b.value@ > u128::MAX@,
    Err(Fail::Fatal(_)) => a.tag != b.tag,
    Err(_) => false,
}))]
pub fn sum_partial(a: Tagged, b: Tagged) -> Result<Tagged, Fail<PartialRejection, lanes!(Fatal)>> {
    checked_add(a, b).lift()
}

/// L2: `narrow_rejected` on a bare rejection, then `?` into a `Fault`. Every
/// failure ends in `Fatal`.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => a.tag == b.tag && t.value@ == a.value@ + b.value@,
    Err(Fault::Fatal(_)) => a.tag != b.tag || a.value@ + b.value@ > u128::MAX@,
    Err(_) => false,
}))]
pub fn sum_or_fatal(a: Tagged, b: Tagged) -> Result<Tagged, Fault<lanes!(Fatal)>> {
    Ok(checked_add(a, b).narrow_rejected()?)
}

/// L3: `narrow_rejected` on a `Fail`: the rejections become `Fatal`.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => enabled && t.value@ == a.value@ + b.value@,
    Err(Fault::Fatal(_)) => !enabled
        || a.tag != b.tag
        || a.value@ + b.value@ > u128::MAX@,
    Err(_) => false,
}))]
pub fn sum_fail_or_fatal(
    enabled: bool,
    a: Tagged,
    b: Tagged,
) -> Result<Tagged, Fault<lanes!(Fatal)>> {
    sum_fail(enabled, a, b).narrow_rejected()
}

/// L4: `?` widens the lane set. The rejection is unchanged and no `Transient`
/// or `Fatal` appears.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => enabled && t.value@ == a.value@ + b.value@,
    Err(Fail::Rejected(UpperRejection::Disabled)) => !enabled,
    Err(Fail::Rejected(UpperRejection::WrongTag)) => enabled && a.tag != b.tag,
    Err(Fail::Rejected(UpperRejection::SumOverflow)) => enabled
        && a.tag == b.tag
        && a.value@ + b.value@ > u128::MAX@,
    Err(_) => false,
}))]
pub fn sum_wide(
    enabled: bool,
    a: Tagged,
    b: Tagged,
) -> Result<Tagged, Fail<UpperRejection, lanes!(Transient, Fatal)>> {
    Ok(sum_fail(enabled, a, b)?)
}

/// L5: the shape of a service function. `loaded` stands for the result of an
/// IO step. A fault from it keeps its lane; otherwise the only failures are
/// the two rejections of the addition.
#[cfg_attr(creusot, ensures(match loaded {
    Ok(a) => match result {
        Ok(t) => a.tag == b.tag && t.value@ == a.value@ + b.value@,
        Err(Fail::Rejected(UpperRejection::WrongTag)) => a.tag != b.tag,
        Err(Fail::Rejected(UpperRejection::SumOverflow)) => a.tag == b.tag
            && a.value@ + b.value@ > u128::MAX@,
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
pub fn add_loaded(
    loaded: Result<Tagged, Fault<lanes!(Transient, Fatal)>>,
    b: Tagged,
) -> Result<Tagged, Fail<UpperRejection, lanes!(Transient, Fatal)>> {
    let a = loaded?;
    Ok(checked_add(a, b)?)
}

#[cfg(test)]
mod tests {
    use errlanes::{Transient, TransientKind};

    use super::*;

    fn one(value: u128) -> Tagged {
        Tagged { value, tag: 1 }
    }

    fn two(value: u128) -> Tagged {
        Tagged { value, tag: 2 }
    }

    #[test]
    fn partial_lift_and_narrowing() {
        assert_eq!(sum_partial(one(1), one(2)).unwrap().value, 3);
        assert!(matches!(
            sum_partial(one(u128::MAX), one(1)),
            Err(Fail::Rejected(PartialRejection::Overflow))
        ));
        assert!(matches!(sum_partial(one(1), two(1)), Err(Fail::Fatal(_))));

        assert_eq!(sum_or_fatal(one(1), one(2)).unwrap().value, 3);
        assert!(matches!(
            sum_or_fatal(one(u128::MAX), one(1)),
            Err(Fault::Fatal(_))
        ));
        assert!(matches!(
            sum_fail_or_fatal(false, one(1), one(2)),
            Err(Fault::Fatal(_))
        ));
    }

    #[test]
    fn widening_and_fault_passthrough() {
        assert!(matches!(
            sum_wide(false, one(1), one(2)),
            Err(Fail::Rejected(UpperRejection::Disabled))
        ));

        assert_eq!(add_loaded(Ok(one(1)), one(2)).unwrap().value, 3);
        assert!(matches!(
            add_loaded(Ok(one(1)), two(2)),
            Err(Fail::Rejected(UpperRejection::WrongTag))
        ));
        let deadlock = Fault::Transient(Transient::new(TransientKind::Deadlock));
        assert!(matches!(
            add_loaded(Err(deadlock), one(2)),
            Err(Fail::Transient(_))
        ));
    }
}

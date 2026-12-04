//! Level 2 of the Creusot consumer test: functions that propagate level 1's
//! `LowerRejection` into their own rejection types through `derive(Lift)`,
//! `compose`, `Fail` and `.lift()`, with contracts that name the rejection on
//! both sides of each conversion. See `errlanes/VERIFICATION.md`.

#[cfg(creusot)]
use creusot_std::macros::ensures;
use errlanes::{Fail, ResultExt, lanes};
// Named only by the contract of `sum_from` and by the tests.
#[cfg(any(creusot, test))]
use errlanes_creusot_lower::LowerRejection;
use errlanes_creusot_lower::{Tagged, checked_add};

mod rejection;
pub use rejection::*;

mod lanes;
pub use lanes::*;

mod codes;
pub use codes::*;

#[cfg_attr(creusot, creusot_std::macros::trusted)]
pub mod service;

/// R1: `?` through the `From` that `derive(Lift)` generates.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => enabled && t.value@ == a.value@ + b.value@,
    Err(UpperRejection::Disabled) => !enabled,
    Err(UpperRejection::WrongTag) => enabled && a.tag != b.tag,
    Err(UpperRejection::SumOverflow) => enabled
        && a.tag == b.tag
        && a.value@ + b.value@ > u128::MAX@,
}))]
pub fn sum(enabled: bool, a: Tagged, b: Tagged) -> Result<Tagged, UpperRejection> {
    if !enabled {
        return Err(UpperRejection::Disabled);
    }
    Ok(checked_add(a, b)?)
}

/// R2: `?` through the `From` that `compose` generates.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => !paused && t.value@ == a.value@ + b.value@,
    Err(ComposedRejection::Paused) => paused,
    Err(ComposedRejection::LowerTagMismatch) => !paused && a.tag != b.tag,
    Err(ComposedRejection::LowerOverflow) => !paused
        && a.tag == b.tag
        && a.value@ + b.value@ > u128::MAX@,
}))]
pub fn sum_composed(paused: bool, a: Tagged, b: Tagged) -> Result<Tagged, ComposedRejection> {
    if paused {
        return Err(ComposedRejection::Paused);
    }
    Ok(checked_add(a, b)?)
}

/// R3: `?` from a bare rejection into a `Fail`. The rejection stays in the
/// `Rejected` lane, lifted, and no fault can appear.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => enabled && t.value@ == a.value@ + b.value@,
    Err(Fail::Rejected(UpperRejection::Disabled)) => !enabled,
    Err(Fail::Rejected(UpperRejection::WrongTag)) => enabled && a.tag != b.tag,
    Err(Fail::Rejected(UpperRejection::SumOverflow)) => enabled
        && a.tag == b.tag
        && a.value@ + b.value@ > u128::MAX@,
    Err(_) => false,
}))]
pub fn sum_fail(
    enabled: bool,
    a: Tagged,
    b: Tagged,
) -> Result<Tagged, Fail<UpperRejection, lanes!(Fatal)>> {
    if !enabled {
        return Err(Fail::Rejected(UpperRejection::Disabled));
    }
    Ok(checked_add(a, b)?)
}

/// R4: the same through `.lift()`. The lift is total here, so the `Fatal` lane
/// that `.lift()` enables is proved unreachable.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => enabled && t.value@ == a.value@ + b.value@,
    Err(Fail::Rejected(UpperRejection::Disabled)) => !enabled,
    Err(Fail::Rejected(UpperRejection::WrongTag)) => enabled && a.tag != b.tag,
    Err(Fail::Rejected(UpperRejection::SumOverflow)) => enabled
        && a.tag == b.tag
        && a.value@ + b.value@ > u128::MAX@,
    Err(_) => false,
}))]
pub fn sum_lift(
    enabled: bool,
    a: Tagged,
    b: Tagged,
) -> Result<Tagged, Fail<UpperRejection, lanes!(Fatal)>> {
    if !enabled {
        return Err(Fail::Rejected(UpperRejection::Disabled));
    }
    checked_add(a, b).lift()
}

/// R5: `?` and `.into()` through the `From` that `#[rejection(from)]`
/// generates. Each conversion ends in the variant that wraps its source.
#[cfg_attr(creusot, ensures(match result {
    Ok(t) => !halted && t.value@ == a.value@ + b.value@,
    Err(FromRejection::Halted(_)) => halted,
    Err(FromRejection::Lower(LowerRejection::TagMismatch)) => !halted && a.tag != b.tag,
    Err(FromRejection::Lower(LowerRejection::Overflow)) => !halted
        && a.tag == b.tag
        && a.value@ + b.value@ > u128::MAX@,
}))]
pub fn sum_from(halted: bool, a: Tagged, b: Tagged) -> Result<Tagged, FromRejection> {
    if halted {
        return Err(Halted.into());
    }
    Ok(checked_add(a, b)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_from() {
        assert_eq!(sum_from(false, one(1), one(2)).unwrap().value, 3);
        assert!(matches!(
            sum_from(true, one(1), one(2)),
            Err(FromRejection::Halted(Halted))
        ));
        assert!(matches!(
            sum_from(false, one(u128::MAX), one(1)),
            Err(FromRejection::Lower(LowerRejection::Overflow))
        ));
        assert!(matches!(
            sum_from(false, one(1), two(1)),
            Err(FromRejection::Lower(LowerRejection::TagMismatch))
        ));
    }

    fn one(value: u128) -> Tagged {
        Tagged { value, tag: 1 }
    }

    fn two(value: u128) -> Tagged {
        Tagged { value, tag: 2 }
    }

    #[test]
    fn derived_lift_and_compose() {
        assert_eq!(sum(true, one(1), one(2)).unwrap().value, 3);
        assert!(matches!(
            sum(false, one(1), one(2)),
            Err(UpperRejection::Disabled)
        ));
        let overflow = sum(true, one(u128::MAX), one(1)).unwrap_err();
        assert!(matches!(overflow, UpperRejection::SumOverflow));
        // A plain lift arm forwards the source's code.
        assert_eq!(overflow.to_string(), "LOWER_OVERFLOW");
        assert!(matches!(
            sum(true, one(1), two(1)),
            Err(UpperRejection::WrongTag)
        ));

        assert!(matches!(
            sum_composed(true, one(1), one(2)),
            Err(ComposedRejection::Paused)
        ));
        assert!(matches!(
            sum_composed(false, one(u128::MAX), one(1)),
            Err(ComposedRejection::LowerOverflow)
        ));
        assert!(matches!(
            sum_composed(false, one(1), two(1)),
            Err(ComposedRejection::LowerTagMismatch)
        ));
    }

    #[test]
    fn into_fail_and_lift() {
        for f in [sum_fail, sum_lift] {
            assert_eq!(f(true, one(1), one(2)).unwrap().value, 3);
            assert!(matches!(
                f(false, one(1), one(2)),
                Err(Fail::Rejected(UpperRejection::Disabled))
            ));
            assert!(matches!(
                f(true, one(u128::MAX), one(1)),
                Err(Fail::Rejected(UpperRejection::SumOverflow))
            ));
            assert!(matches!(
                f(true, one(1), two(1)),
                Err(Fail::Rejected(UpperRejection::WrongTag))
            ));
        }
    }
}

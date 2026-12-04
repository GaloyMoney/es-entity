//! Contracts over the code and level of a rejection. `#[rejection(creusot)]`
//! puts a contract on the generated `Rejection::code` and `level`, so a caller
//! can prove which code a failure reports and at which level it is logged.

#[cfg(creusot)]
use creusot_std::macros::ensures;
use errlanes::{Level, Rejection};
use errlanes_creusot_lower::Tagged;
// Named only in a contract and in the tests.
#[cfg(any(creusot, test))]
use errlanes_creusot_lower::LowerRejectionCode;

use crate::{
    ComposedRejection, Halted, HaltedCode, UpperRejection, UpperRejectionCode, WrapperRejection,
    WrapperRejectionCode, sum, sum_composed,
};

/// C1: the code of every way `sum` fails. `SumOverflow` and `WrongTag` forward
/// to the code of the `LowerRejection` they lift.
#[cfg_attr(creusot, ensures(match result {
    None => enabled && a.value@ + b.value@ <= u128::MAX@,
    Some(UpperRejectionCode::Disabled) => !enabled,
    Some(UpperRejectionCode::WrongTag(c)) => c == LowerRejectionCode::TagMismatch
        && enabled && a.tag != b.tag,
    Some(UpperRejectionCode::SumOverflow(c)) => c == LowerRejectionCode::Overflow
        && enabled && a.tag == b.tag
        && a.value@ + b.value@ > u128::MAX@,
}))]
pub fn sum_code(enabled: bool, a: Tagged, b: Tagged) -> Option<UpperRejectionCode> {
    match sum(enabled, a, b) {
        Ok(_) => None,
        Err(rejection) => Some(rejection.code()),
    }
}

/// C2: no rejection of `sum_composed` is logged above `Warn`, including the
/// cases `compose` imports from `LowerRejection`.
#[cfg_attr(creusot, ensures(match result {
    None => !paused,
    Some(level) => level == Level::Warn,
}))]
pub fn sum_composed_level(paused: bool, a: Tagged, b: Tagged) -> Option<Level> {
    match sum_composed(paused, a, b) {
        Ok(_) => None,
        Err(rejection) => Some(ComposedRejection::level(&rejection)),
    }
}

/// C3: a `delegate` variant reports the code and level of the rejection it
/// wraps, and a variant with a payload and its own level reports those.
#[cfg_attr(creusot, ensures(match result.0 {
    WrapperRejectionCode::Upper(c) => c == UpperRejectionCode::Disabled
        && limit@ == 0 && result.1 == Level::Warn,
    WrapperRejectionCode::OverLimit => limit@ > 0 && result.1 == Level::Error,
}))]
pub fn wrapper_code(limit: u128) -> (WrapperRejectionCode, Level) {
    let rejection = if limit == 0 {
        WrapperRejection::Upper(UpperRejection::Disabled)
    } else {
        WrapperRejection::OverLimit { limit }
    };
    (rejection.code(), rejection.level())
}

/// C4: a rejection struct has one code and one level.
#[cfg_attr(creusot, ensures(result.0 == HaltedCode::Halted && result.1 == Level::Info))]
pub fn halted_code() -> (HaltedCode, Level) {
    let rejection = Halted;
    (rejection.code(), rejection.level())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(value: u128) -> Tagged {
        Tagged { value, tag: 1 }
    }

    #[test]
    fn codes_and_levels() {
        assert_eq!(sum_code(true, one(1), one(2)), None);
        assert_eq!(
            sum_code(false, one(1), one(2)),
            Some(UpperRejectionCode::Disabled)
        );
        assert_eq!(
            sum_code(true, one(u128::MAX), one(1)),
            Some(UpperRejectionCode::SumOverflow(
                LowerRejectionCode::Overflow
            ))
        );
        assert_eq!(sum_composed_level(true, one(1), one(2)), Some(Level::Warn));
        assert_eq!(
            sum_composed_level(false, one(u128::MAX), one(1)),
            Some(Level::Warn)
        );
        assert_eq!(
            wrapper_code(0),
            (
                WrapperRejectionCode::Upper(UpperRejectionCode::Disabled),
                Level::Warn
            )
        );
        assert_eq!(
            wrapper_code(5),
            (WrapperRejectionCode::OverLimit, Level::Error)
        );
        assert_eq!(halted_code(), (HaltedCode::Halted, Level::Info));
    }
}

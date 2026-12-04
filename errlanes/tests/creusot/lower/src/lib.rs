//! Level 1 of the Creusot consumer test: a function that returns an errlanes
//! rejection, with a contract that names the variant. See
//! `errlanes/VERIFICATION.md`.

#[cfg(creusot)]
use creusot_std::macros::ensures;

mod rejection;
// A glob, so that the hidden `LowerRejectionSchema` macro that
// `errlanes::compose` looks up next to the type is re-exported too.
pub use rejection::*;

/// A value with a tag. Two values add only if their tags agree.
#[derive(Debug, Clone, Copy)]
pub struct Tagged {
    pub value: u128,
    pub tag: u8,
}

#[cfg_attr(creusot, ensures(match result {
    Ok(s) => a.tag == b.tag
        && s.tag == a.tag
        && s.value@ == a.value@ + b.value@,
    Err(LowerRejection::TagMismatch) => a.tag != b.tag,
    Err(LowerRejection::Overflow) => a.tag == b.tag
        && a.value@ + b.value@ > u128::MAX@,
}))]
pub fn checked_add(a: Tagged, b: Tagged) -> Result<Tagged, LowerRejection> {
    if a.tag != b.tag {
        return Err(LowerRejection::TagMismatch);
    }
    match a.value.checked_add(b.value) {
        Some(value) => Ok(Tagged { value, tag: a.tag }),
        None => Err(LowerRejection::Overflow),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use errlanes::Rejection;

    #[test]
    fn checked_add_rejections() {
        let one = |value| Tagged { value, tag: 1 };
        assert_eq!(checked_add(one(1), one(2)).unwrap().value, 3);
        let overflow = checked_add(one(u128::MAX), one(1)).unwrap_err();
        assert_eq!(overflow.code(), LowerRejectionCode::Overflow);
        assert_eq!(overflow.to_string(), "LOWER_OVERFLOW");
        let other = Tagged { value: 1, tag: 2 };
        assert!(matches!(
            checked_add(one(1), other),
            Err(LowerRejection::TagMismatch)
        ));
    }
}

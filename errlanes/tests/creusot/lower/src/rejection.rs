//! The rejection type. `#[rejection(creusot)]` makes the derive mark the
//! generated items Creusot cannot translate as trusted itself, so this module
//! is verified like any other. See `errlanes/VERIFICATION.md`.

#[derive(Debug, errlanes::Rejection)]
#[rejection(creusot)]
pub enum LowerRejection {
    #[rejection(code = "LOWER_OVERFLOW")]
    Overflow,
    #[rejection(code = "LOWER_TAG_MISMATCH")]
    TagMismatch,
}

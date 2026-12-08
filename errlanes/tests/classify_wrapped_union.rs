//! `.classify::<W>()` through a wrapper over a *union* of leaf errors, with
//! no hand-written conversion anywhere.
//!
//! The shape is the one the `errlanes-classify-through-a-wrapped-union`
//! handoff describes, reproduced across module boundaries because a derive
//! sees only the tokens of the item it is on: a leaf per operation
//! (`money`), one union over the leaves (`currencies`), and a classifier
//! newtype over the union per consuming crate (`accounting`). The call site
//! names only the wrapper — `From` is not transitive, so before
//! [`errlanes::ClassifyFrom`] the first hop had to be spelled by hand
//! (`.map_err(MoneyRejection::from)`).

use errlanes::{Fatal, FatalKind, Fault, ResultExt, lanes};

/// Stands in for cala-money: one precise rejection per operation, which is
/// the point of it and stays.
mod money {
    #[derive(Debug, errlanes::Rejection)]
    #[rejection(code = "MUL_OVERFLOW", description = "the multiplication overflowed")]
    #[error("multiplication overflowed")]
    pub struct MulRejection;

    #[derive(Debug, errlanes::Rejection)]
    #[rejection(code = "DIV_BY_ZERO", description = "the divisor was zero")]
    #[error("division by zero")]
    pub struct DivRejection;

    #[derive(Debug, errlanes::Rejection)]
    #[rejection(code = "RESCALE_INEXACT", description = "the rescale was not exact")]
    #[error("rescale was not exact")]
    pub struct RescaleRejection;
}

/// Stands in for lana's `lib/currencies`: the union, declared once.
mod currencies {
    #[derive(Debug, errlanes::Rejection)]
    pub enum MoneyRejection {
        #[rejection(delegate, from)]
        #[error("{0}")]
        Mul(super::money::MulRejection),
        #[rejection(delegate, from)]
        #[error("{0}")]
        Div(super::money::DivRejection),
        #[rejection(delegate, from)]
        #[error("{0}")]
        Rescale(super::money::RescaleRejection),
    }
}

/// Stands in for a consuming crate: a classifier newtype over the union,
/// pinning the lane this crate's arithmetic takes when it goes wrong.
mod accounting {
    #[derive(Debug, errlanes::Classify)]
    #[classify(fatal(Invariant), from)]
    #[error("financial report amount overflow")]
    pub(crate) struct ReportAmountOverflow(#[source] super::currencies::MoneyRejection);
}

use accounting::ReportAmountOverflow;

fn checked_mul() -> Result<u64, money::MulRejection> {
    Err(money::MulRejection)
}

fn checked_div() -> Result<u64, money::DivRejection> {
    Err(money::DivRejection)
}

fn rescale() -> Result<u64, money::RescaleRejection> {
    Err(money::RescaleRejection)
}

fn union_valued() -> Result<u64, currencies::MoneyRejection> {
    Err(currencies::MoneyRejection::Mul(money::MulRejection))
}

// The acceptance line: a leaf two `From` hops from the wrapper, classified
// at the call site with no `map_err` and no hand-written conversion.
fn report_from_leaf() -> Result<u64, Fault<lanes!(Fatal)>> {
    let total = checked_mul().classify::<ReportAmountOverflow>()?;
    Ok(total)
}

#[test]
fn a_leaf_classifies_into_a_wrapper_over_the_union() {
    match report_from_leaf() {
        Err(Fault::Fatal(fatal)) => assert_eq!(fatal.kind, FatalKind::Invariant),
        other => panic!("expected Fatal(Invariant), got {other:?}"),
    }
}

#[test]
fn every_leaf_of_the_union_reaches_the_same_wrapper() {
    fn classify_each() -> Result<(), Fault<lanes!(Fatal)>> {
        assert!(checked_mul().classify::<ReportAmountOverflow>().is_err());
        assert!(checked_div().classify::<ReportAmountOverflow>().is_err());
        assert!(rescale().classify::<ReportAmountOverflow>().is_err());
        Ok(())
    }
    classify_each().unwrap();
}

#[test]
fn the_union_itself_still_classifies_through_the_reflexive_from() {
    let wrapped: Result<u64, ReportAmountOverflow> =
        union_valued().classify::<ReportAmountOverflow>();
    assert!(wrapped.is_err());
}

#[test]
fn the_leaf_survives_in_the_source_chain() {
    let error = checked_div()
        .classify::<ReportAmountOverflow>()
        .expect_err("the division rejected");
    let fatal: Fatal = Fatal::from_error(FatalKind::Invariant, error);
    let rendered = format!("{fatal:?}");
    assert!(
        rendered.contains("Div"),
        "the leaf must stay in the chain: {rendered}"
    );

    let mut cause: &(dyn std::error::Error + 'static) = &fatal;
    let mut saw_leaf = false;
    while let Some(next) = std::error::Error::source(cause) {
        if next.downcast_ref::<money::DivRejection>().is_some() {
            saw_leaf = true;
            break;
        }
        cause = next;
    }
    assert!(saw_leaf, "the leaf rejection must be reachable by downcast");
}

/// A classifier whose `From` a derive could never write — siblings to fill,
/// a context string to build — bridges its own hand-written `From` with
/// `classify_from(..)`, and `.classify::<W>()` keeps reaching it.
mod handwritten {
    #[derive(Debug, errlanes::Classify)]
    #[classify(fatal(Dependency), classify_from(super::money::MulRejection))]
    #[error("{context}")]
    pub(crate) struct Annotated {
        #[source]
        pub(crate) source: super::money::MulRejection,
        pub(crate) context: String,
    }

    impl From<super::money::MulRejection> for Annotated {
        fn from(source: super::money::MulRejection) -> Self {
            Self {
                source,
                context: "price × quantity".into(),
            }
        }
    }
}

#[test]
fn a_hand_written_from_is_bridged_by_classify_from() {
    let error = checked_mul()
        .classify::<handwritten::Annotated>()
        .expect_err("the multiplication rejected");
    assert_eq!(error.context, "price × quantity");
    assert_eq!(error.to_string(), "price × quantity");
}

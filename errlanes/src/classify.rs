//! How a local error enters the lanes: which part is a typed domain outcome
//! ([`Fail::Rejected`]) and which fault lanes the rest can take.
//!
//! A foreign error (`sqlx::Error`, `serde_json::Error`, `reqwest::Error`, …)
//! never implements [`Classify`] itself unless errlanes blesses it behind a
//! `classify-*` feature (`sqlx.rs`, `serde_json.rs`, `reqwest.rs`) — a
//! consumer wraps it in a local type that does, via
//! `#[derive(errlanes::Classify)]` or by hand, and enters with
//! `.classify::<Wrapper>()?`.

use std::{convert::Infallible, error::Error};

use crate::{
    fail::{Fail, Rejection},
    profile::LaneProfile,
};

/// The rejected slot of a [`Classify`] type: a [`Rejection`], or `Infallible`
/// for a type that never rejects — the same encoding a disabled lane slot
/// uses.
pub trait RejectedSlot: Send + Sync + 'static {}
impl RejectedSlot for Infallible {}
impl<R: Rejection> RejectedSlot for R {}

/// The pairwise union of two rejected slots — `derive(Classify)` folds a
/// mixed wrapper's `Rejected` this way across its `delegate` variants,
/// order-independent: at most one of the two may be a genuine `Rejection`
/// (the other `Infallible`), so there is always exactly one sensible `Out`.
/// Two genuine, *different* `Rejection`s have no impl here at all — that is
/// the "a mixed wrapper rejects through one type; compose them" rule,
/// enforced by the type system rather than by the derive trying to read
/// ahead across fields it cannot resolve the types of.
#[doc(hidden)]
pub trait RejectedUnion<Other: RejectedSlot>: RejectedSlot {
    type Out: RejectedSlot;
}
impl RejectedUnion<Infallible> for Infallible {
    type Out = Infallible;
}
impl<R: Rejection> RejectedUnion<Infallible> for R {
    type Out = R;
}
impl<R: Rejection> RejectedUnion<R> for Infallible {
    type Out = R;
}
impl<R: Rejection> RejectedUnion<R> for R {
    type Out = R;
}

/// How a local error enters the lanes: which part is a typed domain outcome
/// that a caller can correct, and which fault lanes the rest can take.
///
/// A pure [`Rejection`] gets this for free (the blanket below): all of it is
/// rejected, no lanes. A fault wrapper or a mixed wrapper implements it
/// directly, by hand or via `#[derive(errlanes::Classify)]`. A type is one or
/// the other, never both — `Rejection` and a direct `Classify` impl on the
/// same type conflict (`E0119`).
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not say how it enters the lanes",
    note = "derive `errlanes::Rejection` if a caller can correct it, or `errlanes::Classify` \
            with a lane (`#[classify(fatal(Kind))]`, …); a foreign error is wrapped in a \
            local type first"
)]
pub trait Classify: Error + Send + Sync + 'static {
    type Rejected: RejectedSlot;
    type Lanes: LaneProfile;

    fn classify(self) -> Fail<Self::Rejected, Self::Lanes>;
}

/// How a foreign error reaches a local [`Classify`] wrapper at a
/// `.classify::<W>()` call site — the bound [`ResultExt::classify`] asks
/// for.
///
/// [`ResultExt::classify`]: crate::ResultExt::classify
///
/// `From` would be the obvious bound, and was the original one, but `From`
/// is not transitive: a wrapper over a *union* of leaf errors
///
/// ```text
/// struct ReportAmountOverflow(MoneyRejection);   // `From<MoneyRejection>`
/// enum MoneyRejection { Mul(MulRejection), .. }  // `From<MulRejection>`
/// ```
///
/// is two hops away from a `MulRejection`, so every call site had to spell
/// the first hop by hand (`.map_err(MoneyRejection::from)`). The derive
/// cannot close the gap with `From` itself: the leaf list lives in another
/// crate, and a blanket `impl<E: Into<Inner>> From<E> for W` overlaps
/// core's reflexive `From` (`E0119`).
///
/// This trait is errlanes', so the derive can express the hop *once*, as a
/// bound rather than as an impl per leaf. `#[derive(errlanes::Classify)]`
/// (and `#[derive(errlanes::Rejection)]`) emit it for every `from` they
/// already emit a `From` for:
///
/// - a single-field newtype with `from` gets
///   `impl<E> ClassifyFrom<E> for W where Inner: From<E>` — one impl, every
///   leaf the inner type accepts, including the inner type itself through
///   core's reflexive `From`;
/// - each enum variant with `from` gets a concrete
///   `impl ClassifyFrom<FieldTy> for W` — one per variant, because several
///   *generic* impls for one `W` would overlap (`E0119`).
///
/// A classifier whose `From` is written by hand — a multi-field `with = ..`
/// wrapper that also fills a context string, or an enum whose conversion
/// dispatches on a constraint name — is not something a derive can
/// reproduce, so the derive cannot bridge it either. Name the source types
/// with `#[classify(classify_from(..))]` and the derive emits the bridge
/// through the hand-written `From`:
///
/// ```
/// use errlanes::ResultExt;
///
/// #[derive(Debug, errlanes::Classify)]
/// #[classify(fatal(Dependency), classify_from(std::io::Error))]
/// #[error("{context}")]
/// struct Http {
///     #[source]
///     source: std::io::Error,
///     context: String,
/// }
///
/// impl From<std::io::Error> for Http {
///     fn from(source: std::io::Error) -> Self {
///         Self { source, context: "GET /ticker".into() }
///     }
/// }
///
/// let wrapped: Result<(), Http> =
///     Err(std::io::Error::other("refused")).classify::<Http>();
/// assert!(wrapped.is_err());
/// ```
///
/// A type with no errlanes derive at all — or a [`Rejection`], whose derive
/// has no `classify_from` item — writes the bridge itself:
///
/// ```ignore
/// impl errlanes::ClassifyFrom<Src> for W {
///     fn classify_from(error: Src) -> Self { error.into() }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be classified from `{E}`",
    note = "`.classify::<W>()` needs `W: ClassifyFrom<E>`; derive it with \
            `#[classify(.., from)]` on a newtype over a type that is `From<E>`, or — when the \
            `From<E>` impl is written by hand — name the source with \
            `#[classify(.., classify_from({E}))]`"
)]
pub trait ClassifyFrom<E>: Classify {
    /// Wraps `error` into `Self`, through however many `From` hops the
    /// wrapper's own shape implies.
    fn classify_from(error: E) -> Self;
}

/// Reflexive, as core's `impl<T> From<T> for T` is: a wrapper is reachable
/// from itself, by identity. `.classify::<W>()` on a `Result<T, W>` was
/// legal under the old `From` bound for exactly this reason, so it stays
/// legal under this one — and a wrapper that derives no `from` at all is
/// still classifiable from its own type.
///
/// This does not overlap a derive-emitted bridge: that one is generic in
/// the *source* and bounded `Inner: From<Src>`, which at `Src = Self` would
/// mean the payload type converts from the wrapper that holds it.
impl<W: Classify> ClassifyFrom<W> for W {
    #[cfg_attr(creusot, creusot_std::macros::ensures(result == error))]
    fn classify_from(error: W) -> Self {
        error
    }
}

/// A [`Rejection`] is the special case of [`Classify`]: all of it is
/// rejected, no lanes.
impl<R: Rejection> Classify for R {
    type Rejected = R;
    type Lanes = crate::profile::NoLanes;

    #[cfg_attr(creusot, creusot_std::macros::ensures(result == Fail::Rejected(self)))]
    fn classify(self) -> Fail<R, Self::Lanes> {
        Fail::Rejected(self)
    }
}

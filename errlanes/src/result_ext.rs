//! `ResultExt` — the one trait a consumer imports to move a `Result` from one
//! error signature to another. `lift`, `into_fault`, `into_fail`, the three
//! `narrow_*`, `rejected`, `classify`, and (under `tracing`) `record` all
//! relocate a `Result`'s error, so they live on one blanket-implemented trait
//! rather than one import per verb.

#[cfg(creusot)]
use creusot_std::{
    macros::{ensures, requires},
    std::ops::{FnExt, FnOnceExt},
};

use std::convert::Infallible;

use crate::{
    carrier::{IntoLanes, fail_into_fault, kind},
    classify::ClassifyFrom,
    fail::{Fail, Fault, Laned, Lift, Rejection, UnmappedInto},
    lane::{Denied, Fatal},
    profile::{LaneProfile, NarrowDenied, WithoutDenied},
};

/// Sealed. The error-level engine for [`ResultExt::narrow_rejected`] — keyed
/// on the source shape: a `Fail` narrows to
/// the `Fault` of its own profile, a bare `Rejection` to the bare `Fatal`.
/// Both outputs are associated types, read off
/// the source, so `.narrow_rejected()?` never needs a destination named at the
/// call site.
///
/// One impl over `S: IntoLanes`, handing off to [`NarrowRejectedBy`] on the
/// concrete shape type.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no rejected lane to narrow",
    note = "`narrow_rejected` is for a `Fail<D, L>`, or a bare `Rejection`, with no \
            caller left to correct the rejection; a `Fault<L>` has no rejected lane at all"
)]
pub trait NarrowRejectedLane: narrow_sealed::Sealed {
    type Narrowed;
    fn narrow_rejected(self) -> Self::Narrowed;
}

mod narrow_sealed {
    use crate::carrier::IntoLanes;
    pub trait Sealed {}
    impl<S: IntoLanes> Sealed for S {}
}

impl<S: IntoLanes> NarrowRejectedLane for S
where
    S::Shape: NarrowRejectedBy<S>,
{
    type Narrowed = <S::Shape as NarrowRejectedBy<S>>::Narrowed;
    #[cfg_attr(creusot, ensures(
        <S::Shape as NarrowRejectedBy<S>>::narrow.postcondition((self,), result)
    ))]
    fn narrow_rejected(self) -> Self::Narrowed {
        <S::Shape as NarrowRejectedBy<S>>::narrow(self)
    }
}

#[doc(hidden)]
pub trait NarrowRejectedBy<S> {
    type Narrowed;
    fn narrow(s: S) -> Self::Narrowed;
}

impl<D: Rejection, L: LaneProfile<Fatal = Fatal>> NarrowRejectedBy<Fail<D, L>> for kind::Fail {
    type Narrowed = Fault<L>;
    #[cfg_attr(creusot, ensures(Fail::<D, L>::narrow_rejected.postcondition((s,), result)))]
    fn narrow(s: Fail<D, L>) -> Fault<L> {
        Fail::narrow_rejected(s)
    }
}

/// A bare rejection has no profile to keep, so narrowing it yields the bare
/// payload: `Fatal(Invariant)` with the rejection as its (opaque) source. `?`
/// then carries that into any `Fault<L>` or `Fail<D, L>` whose `Fatal` lane
/// is enabled — the destination profile is read off the function signature,
/// never named at the call site.
impl<R: Rejection> NarrowRejectedBy<R> for kind::Source {
    type Narrowed = Fatal;
    fn narrow(s: R) -> Fatal {
        crate::fail::invariant_from_rejection(s)
    }
}

/// Sealed. The error-level engine for [`ResultExt::narrow_denied`], shared by
/// both carriers — `Fail` and `Fault` each still have a denied lane to
/// narrow.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no denied lane to narrow",
    note = "`narrow_denied` is only available on a profile whose `Denied` lane is enabled"
)]
pub trait NarrowDeniedLane: crate::fail::sealed::Sealed {
    type Narrowed;
    fn narrow_denied(self) -> Self::Narrowed;
}

// `L: LaneProfile<Denied = Denied>` (the concrete marker, not the generic
// `Slot<Denied>`) is load-bearing: `NarrowDenied<F>` also has a blanket impl
// for `Infallible` (a disabled slot), so bounding on `NarrowDenied` alone
// would make this engine — and so `ResultExt::narrow_denied` — callable even
// when the profile has no `Denied` lane at all, turning narrowing into a
// silent identity on an already-absent lane instead of the compile error
// decision 2 requires. The inherent `Fault::narrow_denied`/`Fail::narrow_denied`
// keep the wider bound; only this engine is deliberately narrower.
impl<D: Rejection, L> NarrowDeniedLane for Fail<D, L>
where
    L: LaneProfile<Denied = Denied>,
    L::Denied: NarrowDenied<L::Fatal>,
{
    type Narrowed = Fail<D, WithoutDenied<L>>;
    #[cfg_attr(creusot, ensures(Fail::<D, L>::narrow_denied.postcondition((self,), result)))]
    fn narrow_denied(self) -> Self::Narrowed {
        Fail::narrow_denied(self)
    }
}

impl<L> NarrowDeniedLane for Fault<L>
where
    L: LaneProfile<Denied = Denied>,
    L::Denied: NarrowDenied<L::Fatal>,
{
    type Narrowed = Fault<WithoutDenied<L>>;
    #[cfg_attr(creusot, ensures(Fault::<L>::narrow_denied.postcondition((self,), result)))]
    fn narrow_denied(self) -> Self::Narrowed {
        Fault::narrow_denied(self)
    }
}

/// A source that can enter its own `Fault` without losing a rejection.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` can reject and cannot enter `Fault`",
    note = "handle the rejection, call `.narrow_rejected()` when justified, or use `.into_fail()`"
)]
pub trait FaultSource: IntoLanes {
    fn own_fault(self) -> Fault<Self::Lanes>;
}
impl<W: IntoLanes<Rejected = Infallible>> FaultSource for W {
    #[cfg_attr(creusot, ensures(exists<f: Fail<Infallible, W::Lanes>>
        W::into_lanes.postcondition((self,), f)
        && match f {
            Fail::Rejected(_) => false,
            Fail::Denied(_) => match result { Fault::Denied(_) => true, _ => false },
            Fail::Transient(_) => match result { Fault::Transient(_) => true, _ => false },
            Fail::Fatal(_) => match result { Fault::Fatal(_) => true, _ => false },
        }))]
    fn own_fault(self) -> Fault<Self::Lanes> {
        fail_into_fault(self.into_lanes())
    }
}

/// A source whose built-in has a rejected lane.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` never rejects",
    note = "use `.into_fault()` instead"
)]
pub trait FailSource: IntoLanes {
    fn own_fail(self) -> Fail<Self::Rejected, Self::Lanes>;
}
impl<W: IntoLanes> FailSource for W
where
    W::Rejected: Rejection,
{
    #[cfg_attr(creusot, ensures(W::into_lanes.postcondition((self,), result)))]
    fn own_fail(self) -> Fail<Self::Rejected, Self::Lanes> {
        self.into_lanes()
    }
}

/// The one trait a consumer imports to move a `Result` between error
/// signatures: lift its rejection, narrow away a lane that is no
/// longer live at this boundary, hand the rejection to the caller as a value,
/// classify a foreign error into a local wrapper, or (under `tracing`) record
/// it onto the current span.
pub trait ResultExt<T, E>: Sized {
    /// Lift a rejection into a new vocabulary and enable `Fatal` for any
    /// unmapped case. `?` subsequently expands the resulting lanes.
    fn lift<P>(self) -> Result<T, Fail<P, <E::Lanes as LaneProfile>::WithFatal>>
    where
        E: IntoLanes,
        E::Rejected: Rejection,
        P: Rejection + Lift<E::Rejected>,
        Fatal: From<<E::Lanes as LaneProfile>::Fatal>,
        P::Unmapped: UnmappedInto<Fatal>;

    /// Narrows away the `Rejected` lane: a rejection with no caller left to
    /// correct it becomes `Fatal(Invariant)`, carrying the rejection as its
    /// source. On a `Fail<D, L>` the result is `Fault<L>`. On a *bare*
    /// `Rejection` — a public method that returns just `R` because its
    /// caller can act on it, consumed by an internal frame that already
    /// proved the precondition — the result is the bare `Fatal`, and `?`
    /// carries it into whatever `Fault`/`Fail` the function returns, so the
    /// destination profile is never named at the call site:
    ///
    /// ```
    /// use errlanes::{Fault, ResultExt, lanes};
    ///
    /// #[derive(Debug, errlanes::Rejection)]
    /// #[rejection(code = "LANE_DISABLED")]
    /// struct LaneDisabled;
    ///
    /// fn listen() -> Result<(), LaneDisabled> {
    ///     Err(LaneDisabled)
    /// }
    ///
    /// // The lane was required at registration: by now, off is an invariant.
    /// fn run() -> Result<(), Fault<lanes!(Transient, Fatal)>> {
    ///     listen().narrow_rejected()?;
    ///     Ok(())
    /// }
    ///
    /// assert!(matches!(run(), Err(Fault::Fatal(_))));
    /// ```
    ///
    /// A `Fault` has no rejected lane to narrow, and that is a compile
    /// error, not an identity:
    ///
    /// ```compile_fail
    /// use errlanes::{Fault, ResultExt, lanes};
    /// fn narrow(value: Result<(), Fault<lanes!(Fatal)>>)
    ///     -> Result<(), Fault<lanes!(Fatal)>>
    /// {
    ///     value.narrow_rejected()
    /// }
    /// ```
    fn narrow_rejected(self) -> Result<T, E::Narrowed>
    where
        E: NarrowRejectedLane;

    /// Narrows away the `Transient` lane: a caller-owned retry loop hands
    /// back the narrowed profile once it stops retrying, so it stops
    /// offering `Transient` to its own callers. `attempts` is what the loop
    /// counted; an exhausted transient becomes `Fatal(Exhausted)` with the
    /// last transient as its source.
    fn narrow_transient(self, attempts: u32) -> Result<T, E::WithoutTransient>
    where
        E: Laned;

    /// Narrows away the `Denied` lane: a denial at a boundary with no
    /// subject (code running as the system) becomes `Fatal(Denied)`. Only
    /// available where `E`'s profile enables `Denied`:
    ///
    /// ```compile_fail
    /// use errlanes::{Fault, ResultExt, lanes};
    /// fn narrow(value: Result<(), Fault<lanes!(Transient, Fatal)>>)
    ///     -> Result<(), Fault<lanes!(Transient, Fatal)>>
    /// {
    ///     value.narrow_denied()
    /// }
    /// ```
    fn narrow_denied(self) -> Result<T, E::Narrowed>
    where
        E: NarrowDeniedLane;

    /// Hands the rejection to the caller as a value and keeps the faults
    /// propagating: `Result<T, Fail<D, L>>` becomes
    /// `Result<Result<T, D>, Fault<L>>`, the `Result`-level form of
    /// [`Fail::rejected`]. The outer `?` carries the faults on into any
    /// enclosing carrier; the inner `Result` is the domain outcome, with the
    /// rejection as its `Err`, matched right where it occurred:
    ///
    /// ```
    /// use errlanes::{Fail, Fault, ResultExt, lanes};
    ///
    /// #[derive(Debug, errlanes::Rejection)]
    /// #[rejection(code = "TIMED_OUT")]
    /// struct TimedOut;
    ///
    /// fn await_completion() -> Result<u64, Fail<TimedOut, lanes!(Transient, Fatal)>> {
    ///     Err(Fail::Rejected(TimedOut))
    /// }
    ///
    /// fn poll_once() -> Result<Option<u64>, Fault<lanes!(Transient, Fatal)>> {
    ///     match await_completion().rejected()? {
    ///         Ok(outcome) => Ok(Some(outcome)),
    ///         Err(TimedOut) => Ok(None),
    ///     }
    /// }
    ///
    /// assert!(poll_once().unwrap().is_none());
    /// ```
    ///
    /// This is the dual of [`narrow_rejected`](Self::narrow_rejected): that
    /// one is for a boundary with no caller left to correct the rejection,
    /// this one for the call site that is going to. There is deliberately no
    /// `Option`-returning accessor on a `Result`: an `as_rejected()` that
    /// answered `None` for both `Ok` and a fault would be the one place a
    /// lane could be dropped without naming it. Only available where `E`
    /// carries a rejected lane; a `Fault` has none:
    ///
    /// ```compile_fail
    /// use errlanes::{Fault, ResultExt, lanes};
    /// fn split(value: Result<(), Fault<lanes!(Fatal)>>) {
    ///     let _ = value.rejected();
    /// }
    /// ```
    fn rejected(self) -> Result<Result<T, E::Rejected>, Fault<E::Lanes>>
    where
        E: IntoLanes,
        E::Rejected: Rejection;

    /// Narrows away the `Rejected` lane after the closure has had first
    /// refusal: `on_rejected` receives the rejection by value and either
    /// recovers with the success value (`Ok`) or hands back the member it
    /// does not handle (`Err`), which is then narrowed exactly as
    /// [`narrow_rejected`](Self::narrow_rejected) would — `Fatal(Invariant)`
    /// with the rejection as an opaque source. Faults already on the result
    /// pass through untouched.
    ///
    /// The closure's `match` is the exhaustiveness proof: when every member
    /// is recovered there is nothing left to narrow, and a member added
    /// later is a compile error in the closure instead of a silent
    /// `Fatal(Invariant)`:
    ///
    /// ```
    /// use errlanes::{Fail, Fault, ResultExt, lanes};
    ///
    /// #[derive(Debug, errlanes::Rejection)]
    /// #[rejection(code = "ALREADY_ADDED")]
    /// struct AlreadyAdded;
    ///
    /// fn add() -> Result<u32, Fail<AlreadyAdded, lanes!(Transient, Fatal)>> {
    ///     Err(Fail::Rejected(AlreadyAdded))
    /// }
    ///
    /// fn ensure_added() -> Result<(), Fault<lanes!(Transient, Fatal)>> {
    ///     add().map(|_| ()).narrow_rejected_with(|AlreadyAdded| Ok(()))
    /// }
    ///
    /// assert!(ensure_added().is_ok());
    /// ```
    ///
    /// Where some members are invariants, the closure hands them back:
    ///
    /// ```
    /// use errlanes::{Fail, Fault, ResultExt, lanes};
    ///
    /// #[derive(Debug, errlanes::Rejection)]
    /// enum Outcome {
    ///     Missing,
    ///     Corrupt,
    /// }
    ///
    /// fn read(value: Result<u32, Fail<Outcome, lanes!(Fatal)>>) -> Result<u32, Fault<lanes!(Fatal)>> {
    ///     value.narrow_rejected_with(|r| match r {
    ///         Outcome::Missing => Ok(0),
    ///         Outcome::Corrupt => Err(r),
    ///     })
    /// }
    ///
    /// assert_eq!(read(Err(Fail::Rejected(Outcome::Missing))).unwrap(), 0);
    /// assert!(matches!(read(Err(Fail::Rejected(Outcome::Corrupt))), Err(Fault::Fatal(_))));
    /// ```
    // `Self` is opaque here, so the trait asks for the closure's precondition
    // on every rejection; the impl for `Result` asks only for the one it has.
    #[cfg_attr(creusot, requires(forall<r: E::Rejected> on_rejected.precondition((r,))))]
    fn narrow_rejected_with(
        self,
        on_rejected: impl FnOnce(E::Rejected) -> Result<T, E::Rejected>,
    ) -> Result<T, Fault<E::Lanes>>
    where
        E: IntoLanes,
        E::Rejected: Rejection,
        E::Lanes: LaneProfile<Fatal = Fatal>;

    /// Maps the rejection with a closure and leaves every other lane as it
    /// is: the `Result`-level form of [`Fail::map_rejected`]. For a
    /// type-level remap use [`lift`](Self::lift); this is for enriching a
    /// rejection with data only the call site has, such as the input that
    /// was attempted: `repo.create(new).await.map_rejected(|r| r.with_attempted(id))?`.
    // As for `narrow_rejected_with`.
    #[cfg_attr(creusot, requires(forall<r: E::Rejected> f.precondition((r,))))]
    fn map_rejected<D2>(self, f: impl FnOnce(E::Rejected) -> D2) -> Result<T, Fail<D2, E::Lanes>>
    where
        E: IntoLanes,
        E::Rejected: Rejection;

    /// Convert a never-rejecting source to its own `Fault` at a box or carrier boundary.
    fn into_fault(self) -> Result<T, Fault<E::Lanes>>
    where
        E: FaultSource;

    /// Convert a rejecting source to its own `Fail` at a foreign carrier boundary.
    fn into_fail(self) -> Result<T, Fail<E::Rejected, E::Lanes>>
    where
        E: FailSource;

    /// `.classify::<W>()` — the verb that turns a foreign error into a local
    /// [`Classify`] wrapper at a one-off call site, so a function that does
    /// not itself return `W` can still enter the lanes through it:
    /// `conn.query(..).await.classify::<DbWrite>()?`.
    ///
    /// The bound is [`ClassifyFrom`], not `From`, so a wrapper over a union
    /// of leaf errors reaches every leaf the union accepts — the hop into
    /// the union is expressed once, in the wrapper's derive, instead of at
    /// every call site.
    ///
    /// [`ClassifyFrom`]: crate::ClassifyFrom
    fn classify<W: ClassifyFrom<E>>(self) -> Result<T, W>;

    /// Records onto the current span, then hands the result straight back —
    /// for a call site that must record and keep going rather than
    /// propagate (`?`), such as a batch dispatcher writing its own
    /// `conclusion` after the fact.
    #[cfg(feature = "tracing")]
    fn record(self) -> Self
    where
        E: Laned;
}

impl<T, E> ResultExt<T, E> for Result<T, E> {
    // A mapped rejection stays `Rejected`, an unmapped one becomes `Fatal`,
    // and a fault never becomes a rejection.
    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(t),
        Err(e) => exists<f: Fail<E::Rejected, E::Lanes>>
            E::into_lanes.postcondition((e,), f)
            && match f {
                Fail::Rejected(r) => exists<l: Result<P, P::Unmapped>>
                    P::lift.postcondition((r,), l)
                    && match l {
                        Ok(p) => result == Err(Fail::Rejected(p)),
                        Err(_) => match result {
                            Err(Fail::Fatal(_)) => true,
                            _ => false,
                        },
                    },
                Fail::Denied(_) => match result {
                    Err(Fail::Denied(_)) => true,
                    _ => false,
                },
                Fail::Transient(_) => match result {
                    Err(Fail::Transient(_)) => true,
                    _ => false,
                },
                Fail::Fatal(_) => match result {
                    Err(Fail::Fatal(_)) => true,
                    _ => false,
                },
            },
    }))]
    fn lift<P>(self) -> Result<T, Fail<P, <E::Lanes as LaneProfile>::WithFatal>>
    where
        E: IntoLanes,
        E::Rejected: Rejection,
        P: Rejection + Lift<E::Rejected>,
        Fatal: From<<E::Lanes as LaneProfile>::Fatal>,
        P::Unmapped: UnmappedInto<Fatal>,
    {
        match self {
            Ok(value) => Ok(value),
            Err(e) => Err(e.into_lanes().lift()),
        }
    }

    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(t),
        Err(e) => exists<n: E::Narrowed>
            E::narrow_rejected.postcondition((e,), n) && result == Err(n),
    }))]
    fn narrow_rejected(self) -> Result<T, E::Narrowed>
    where
        E: NarrowRejectedLane,
    {
        match self {
            Ok(value) => Ok(value),
            Err(e) => Err(NarrowRejectedLane::narrow_rejected(e)),
        }
    }

    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(t),
        Err(e) => exists<n: E::WithoutTransient>
            E::narrow_transient.postcondition((e, attempts), n) && result == Err(n),
    }))]
    fn narrow_transient(self, attempts: u32) -> Result<T, E::WithoutTransient>
    where
        E: Laned,
    {
        match self {
            Ok(value) => Ok(value),
            Err(e) => Err(e.narrow_transient(attempts)),
        }
    }

    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(t),
        Err(e) => exists<n: E::Narrowed>
            E::narrow_denied.postcondition((e,), n) && result == Err(n),
    }))]
    fn narrow_denied(self) -> Result<T, E::Narrowed>
    where
        E: NarrowDeniedLane,
    {
        match self {
            Ok(value) => Ok(value),
            Err(e) => Err(NarrowDeniedLane::narrow_denied(e)),
        }
    }

    // The rejection is handed back as a value; a fault keeps its lane.
    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(Ok(t)),
        Err(e) => exists<f: Fail<E::Rejected, E::Lanes>>
            E::into_lanes.postcondition((e,), f)
            && match f {
                Fail::Rejected(r) => result == Ok(Err(r)),
                Fail::Denied(d) => result == Err(Fault::Denied(d)),
                Fail::Transient(t) => result == Err(Fault::Transient(t)),
                Fail::Fatal(x) => result == Err(Fault::Fatal(x)),
            },
    }))]
    fn rejected(self) -> Result<Result<T, E::Rejected>, Fault<E::Lanes>>
    where
        E: IntoLanes,
        E::Rejected: Rejection,
    {
        match self {
            Ok(value) => Ok(Ok(value)),
            Err(e) => match e.into_lanes().rejected() {
                Ok(rejected) => Ok(Err(rejected)),
                Err(fault) => Err(fault),
            },
        }
    }

    // A rejection the closure recovers is `Ok`; one it hands back becomes
    // `Fatal`; a fault keeps its lane.
    #[cfg_attr(creusot, requires(match self {
        Ok(_) => true,
        Err(e) => forall<f: Fail<E::Rejected, E::Lanes>>
            E::into_lanes.postcondition((e,), f) ==> match f {
                Fail::Rejected(r) => on_rejected.precondition((r,)),
                _ => true,
            },
    }))]
    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(t),
        Err(e) => exists<f: Fail<E::Rejected, E::Lanes>>
            E::into_lanes.postcondition((e,), f)
            && match f {
                Fail::Rejected(r) => exists<o: Result<T, E::Rejected>>
                    on_rejected.postcondition_once((r,), o)
                    && match o {
                        Ok(t) => result == Ok(t),
                        Err(_) => match result {
                            Err(Fault::Fatal(_)) => true,
                            _ => false,
                        },
                    },
                Fail::Denied(d) => result == Err(Fault::Denied(d)),
                Fail::Transient(t) => result == Err(Fault::Transient(t)),
                Fail::Fatal(x) => result == Err(Fault::Fatal(x)),
            },
    }))]
    fn narrow_rejected_with(
        self,
        on_rejected: impl FnOnce(E::Rejected) -> Result<T, E::Rejected>,
    ) -> Result<T, Fault<E::Lanes>>
    where
        E: IntoLanes,
        E::Rejected: Rejection,
        E::Lanes: LaneProfile<Fatal = Fatal>,
    {
        match self {
            Ok(value) => Ok(value),
            Err(e) => match e.into_lanes().rejected() {
                Ok(rejected) => match on_rejected(rejected) {
                    Ok(value) => Ok(value),
                    Err(r) => Err(Fault::Fatal(crate::fail::invariant_from_rejection(r))),
                },
                Err(fault) => Err(fault),
            },
        }
    }

    #[cfg_attr(creusot, requires(match self {
        Ok(_) => true,
        Err(e) => forall<l: Fail<E::Rejected, E::Lanes>>
            E::into_lanes.postcondition((e,), l) ==> match l {
                Fail::Rejected(r) => f.precondition((r,)),
                _ => true,
            },
    }))]
    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(t),
        Err(e) => exists<l: Fail<E::Rejected, E::Lanes>>
            E::into_lanes.postcondition((e,), l)
            && match l {
                Fail::Rejected(r) => exists<d2: D2>
                    f.postcondition_once((r,), d2) && result == Err(Fail::Rejected(d2)),
                Fail::Denied(d) => result == Err(Fail::Denied(d)),
                Fail::Transient(t) => result == Err(Fail::Transient(t)),
                Fail::Fatal(x) => result == Err(Fail::Fatal(x)),
            },
    }))]
    fn map_rejected<D2>(self, f: impl FnOnce(E::Rejected) -> D2) -> Result<T, Fail<D2, E::Lanes>>
    where
        E: IntoLanes,
        E::Rejected: Rejection,
    {
        match self {
            Ok(value) => Ok(value),
            Err(e) => Err(e.into_lanes().map_rejected(f)),
        }
    }

    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(t),
        Err(e) => exists<n: Fault<E::Lanes>>
            E::own_fault.postcondition((e,), n) && result == Err(n),
    }))]
    fn into_fault(self) -> Result<T, Fault<E::Lanes>>
    where
        E: FaultSource,
    {
        match self {
            Ok(value) => Ok(value),
            Err(e) => Err(FaultSource::own_fault(e)),
        }
    }

    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(t),
        Err(e) => exists<n: Fail<E::Rejected, E::Lanes>>
            E::own_fail.postcondition((e,), n) && result == Err(n),
    }))]
    fn into_fail(self) -> Result<T, Fail<E::Rejected, E::Lanes>>
    where
        E: FailSource,
    {
        match self {
            Ok(value) => Ok(value),
            Err(e) => Err(FailSource::own_fail(e)),
        }
    }

    #[cfg_attr(creusot, ensures(match self {
        Ok(t) => result == Ok(t),
        Err(e) => exists<w: W> W::classify_from.postcondition((e,), w) && result == Err(w),
    }))]
    fn classify<W: ClassifyFrom<E>>(self) -> Result<T, W> {
        match self {
            Ok(value) => Ok(value),
            Err(e) => Err(W::classify_from(e)),
        }
    }

    #[cfg(feature = "tracing")]
    #[cfg_attr(creusot, creusot_std::macros::trusted)]
    fn record(self) -> Self
    where
        E: Laned,
    {
        if let Err(e) = &self {
            e.record(&tracing::Span::current());
        }
        self
    }
}

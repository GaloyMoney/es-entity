//! Four error lanes — `Rejected(D)` / `Denied` / `Transient` / `Fatal` —
//! carried in the type instead of re-derived at every layer.
//!
//! See the crate [README](https://github.com/GaloyMoney/es-entity/blob/main/errlanes/README.md)
//! for a step-by-step introduction with runnable examples.

#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

// Creusot (https://github.com/creusot-rs/creusot) contracts. `cfg(creusot)` is
// set only by `cargo creusot`; in a normal build every `cfg_attr(creusot, ..)`
// below vanishes and `creusot-std` is not a dependency. A module marked
// `trusted` is skipped by the verifier, so it must not hold a contract: one
// would be assumed, not proved. `tests/creusot_trust.rs` enforces that.
// See `errlanes/VERIFICATION.md`.
#[cfg(creusot)]
use creusot_std::macros::trusted;

mod carrier;
#[cfg_attr(creusot, trusted)]
mod catalogue;
mod classify;
#[cfg(creusot)]
mod creusot_models;
#[cfg_attr(creusot, trusted)]
mod dynamic;
mod fail;
#[cfg_attr(creusot, trusted)]
mod lane;
mod lanes_macro;
#[cfg_attr(creusot, trusted)]
pub mod profile;
#[cfg_attr(creusot, trusted)]
mod reshape;
mod result_ext;
pub use profile::{AllLanes, LaneProfile, NoLanes};
pub use reshape::{Reshape, WithDenied, WithFatal, WithTransient, WithoutDenied, WithoutTransient};

#[cfg(feature = "classify-sqlx")]
#[cfg_attr(creusot, trusted)]
pub mod sqlx;

#[cfg(feature = "classify-serde-json")]
#[cfg_attr(creusot, trusted)]
pub mod serde_json;

#[cfg(feature = "classify-reqwest")]
#[cfg_attr(creusot, trusted)]
pub mod reqwest;

#[cfg(feature = "tracing")]
#[cfg_attr(creusot, trusted)]
mod record;

pub use carrier::LaneRef;
#[doc(hidden)]
pub use carrier::{IntoLanes, LaneRejected, kind};
#[doc(hidden)]
pub use catalogue::__catalogue;
pub use catalogue::{CodeInfo, Level, RejectionCode};
pub use classify::{Classify, RejectedSlot, RejectedUnion};
pub use fail::{
    Fail, Fault, Laned, Lift, Rejection, RejectionField, RejectionMetadata, RejectionPayload,
    RejectionSource, UnmappedInto,
};
pub use lane::{Denied, Exhausted, Fatal, FatalKind, Lane, Transient, TransientKind};
pub use result_ext::ResultExt;
#[doc(hidden)]
pub use result_ext::{FailSource, FaultSource};
#[doc(hidden)]
pub use result_ext::{NarrowDeniedLane, NarrowRejectedBy, NarrowRejectedLane};

#[cfg(feature = "tracing")]
pub use record::{FIELDS, emit};

#[cfg(feature = "derive")]
pub use errlanes_derive::{__compose_rejection, Classify, Lift, Rejection, compose};

#[cfg(all(feature = "derive", feature = "tracing"))]
pub use errlanes_derive::instrument;

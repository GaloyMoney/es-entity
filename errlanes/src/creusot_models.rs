//! Logical models for the plain enums and structs that implement `PartialEq`
//! / `Ord`. Creusot's contracts for `eq` and `cmp` are stated over the deep
//! model, and each implementation is proved against it.

use creusot_std::{
    logic::{Int, Seq},
    macros::logic,
    model::DeepModel,
};

use crate::{CodeInfo, FatalKind, Lane, Level, TransientKind};

impl DeepModel for Level {
    type DeepModelTy = Int;

    #[logic(open)]
    fn deep_model(self) -> Int {
        match self {
            Level::Trace => 0,
            Level::Debug => 1,
            Level::Info => 2,
            Level::Warn => 3,
            Level::Error => 4,
        }
    }
}

impl DeepModel for Lane {
    type DeepModelTy = Int;

    #[logic(open)]
    fn deep_model(self) -> Int {
        match self {
            Lane::Rejected => 0,
            Lane::Denied => 1,
            Lane::Transient => 2,
            Lane::Fatal => 3,
        }
    }
}

impl DeepModel for TransientKind {
    type DeepModelTy = Int;

    #[logic(open)]
    fn deep_model(self) -> Int {
        match self {
            TransientKind::OptimisticConflict => 0,
            TransientKind::SerializationFailure => 1,
            TransientKind::Deadlock => 2,
            TransientKind::PoolTimeout => 3,
            TransientKind::ConnectionLost => 4,
            TransientKind::UpstreamUnavailable => 5,
            TransientKind::Congestion => 6,
            TransientKind::Other => 7,
        }
    }
}

impl DeepModel for FatalKind {
    type DeepModelTy = Int;

    #[logic(open)]
    fn deep_model(self) -> Int {
        match self {
            FatalKind::Invariant => 0,
            FatalKind::Config => 1,
            FatalKind::CorruptState => 2,
            FatalKind::Dependency => 3,
            FatalKind::Panic => 4,
            FatalKind::Exhausted => 5,
            FatalKind::Denied => 6,
        }
    }
}

/// `Hash` for the lane enums under Creusot, where the standard derive is
/// switched off (see `lane.rs`). Creusot has no specification for `Hash`, so
/// the function is trusted and carries no contract. It hashes the name, which
/// agrees with `Eq`.
macro_rules! hash_by_name {
    ($($ty:ty),*) => {$(
        impl core::hash::Hash for $ty {
            #[creusot_std::macros::trusted]
            fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
                self.as_str().hash(state)
            }
        }
    )*};
}

hash_by_name!(Lane, TransientKind, FatalKind);

/// `Debug` for the >=5-variant unit enums under Creusot. Rust
/// `nightly-2026-10-26` lowers `#[derive(Debug)]` on fieldless enums with five
/// or more variants to a packed string-table helper that Creusot 0.16.0 has no
/// specification for; writing `f.write_str` explicitly keeps these proved with
/// no `#[trusted]`. Normal builds use `#[derive(Debug)]`.
impl core::fmt::Debug for Level {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Level::Trace => "Trace",
            Level::Debug => "Debug",
            Level::Info => "Info",
            Level::Warn => "Warn",
            Level::Error => "Error",
        })
    }
}

impl core::fmt::Debug for TransientKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            TransientKind::OptimisticConflict => "OptimisticConflict",
            TransientKind::SerializationFailure => "SerializationFailure",
            TransientKind::Deadlock => "Deadlock",
            TransientKind::PoolTimeout => "PoolTimeout",
            TransientKind::ConnectionLost => "ConnectionLost",
            TransientKind::UpstreamUnavailable => "UpstreamUnavailable",
            TransientKind::Congestion => "Congestion",
            TransientKind::Other => "Other",
        })
    }
}

impl core::fmt::Debug for FatalKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            FatalKind::Invariant => "Invariant",
            FatalKind::Config => "Config",
            FatalKind::CorruptState => "CorruptState",
            FatalKind::Dependency => "Dependency",
            FatalKind::Panic => "Panic",
            FatalKind::Exhausted => "Exhausted",
            FatalKind::Denied => "Denied",
        })
    }
}

/// As above, for `CodeInfo`: both fields, as the standard derive hashes them.
impl core::hash::Hash for CodeInfo {
    #[creusot_std::macros::trusted]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.code.hash(state);
        self.description.hash(state);
    }
}

impl DeepModel for CodeInfo {
    type DeepModelTy = (Seq<char>, Option<Seq<char>>);

    #[logic(open)]
    fn deep_model(self) -> Self::DeepModelTy {
        (self.code.deep_model(), self.description.deep_model())
    }
}

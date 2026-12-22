//! The operator level and the code catalogue of a rejection family. See
//! `errlanes/VERIFICATION.md` for what Creusot verifies here.

#[cfg(creusot)]
use creusot_std::{
    logic::ord::{OrdLogic, PartialOrdLogic},
    macros::ensures,
    model::DeepModel,
};

use std::{cmp::Ordering, fmt};

/// Operator level, independent of any tracing dependency in the core API.
// Under Creusot, `PartialEq` comes from Creusot's derive, whose `eq` is proved
// against the contract Creusot's `PartialEq` requires, and `Debug` is written
// out in `creusot_models.rs` (nightly-2026-10-26's derive for >=5 unit
// variants uses a packed string-table helper without a Creusot spec). A normal
// build uses the standard derives. `Ord` is written out below, in every build,
// so that the verified ordering is the one that ships.
#[derive(Clone, Copy, Eq)]
#[cfg_attr(not(creusot), derive(Debug, PartialEq))]
#[cfg_attr(creusot, derive(creusot_std::std::cmp::PartialEq))]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    /// Position in declaration order, least severe first.
    #[cfg_attr(creusot, ensures(result@ == self.deep_model()))]
    fn rank(self) -> u8 {
        match self {
            Level::Trace => 0,
            Level::Debug => 1,
            Level::Info => 2,
            Level::Warn => 3,
            Level::Error => 4,
        }
    }
}

/// Declaration order, as `derive(Ord)` would give. The contracts are the ones
/// Creusot's `Ord` and `PartialOrd` require of every implementation.
impl Ord for Level {
    #[cfg_attr(creusot, ensures(
        result == (*self).deep_model().cmp_log((*other).deep_model())
    ))]
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl PartialOrd for Level {
    #[cfg_attr(creusot, ensures(
        result == (*self).deep_model().partial_cmp_log((*other).deep_model())
    ))]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Level {
    /// The upper-case name written to the `error.level` span field.
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Trace => "TRACE",
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

#[cfg(feature = "tracing")]
impl From<Level> for tracing::Level {
    fn from(level: Level) -> Self {
        match level {
            Level::Trace => tracing::Level::TRACE,
            Level::Debug => tracing::Level::DEBUG,
            Level::Info => tracing::Level::INFO,
            Level::Warn => tracing::Level::WARN,
            Level::Error => tracing::Level::ERROR,
        }
    }
}

/// One code a rejection family can resolve to, with its operator-facing text.
///
/// ```
/// use errlanes::{CodeInfo, Rejection, RejectionCode};
///
/// fn describe<R: Rejection>() -> Vec<String> {
///     <R::Code as RejectionCode>::CODES
///         .iter()
///         .map(|CodeInfo { code, description }| {
///             format!("{code}: {}", description.unwrap_or("(undocumented)"))
///         })
///         .collect()
/// }
/// # fn main() {}
/// ```
// `PartialEq` as for `Level`. Under Creusot `Hash` is written out in
// `creusot_models.rs`, because Creusot has no specification for it.
#[derive(Debug, Clone, Copy, Eq)]
#[cfg_attr(not(creusot), derive(PartialEq, Hash))]
#[cfg_attr(creusot, derive(creusot_std::std::cmp::PartialEq))]
pub struct CodeInfo {
    /// The wire identity, exactly what `Into<&'static str>` on the `Code` yields.
    pub code: &'static str,
    /// From `#[rejection(description = "..")]`, else the first paragraph of
    /// the leaf's `///` doc comment, else `None`. Never the `#[error("..")]`
    /// literal: that is a `Display` template, not prose.
    pub description: Option<&'static str>,
}

/// The code type of a rejection family: a closed, enumerable catalogue.
///
/// ```
/// use errlanes::RejectionCode;
///
/// /// The thing is missing.
/// #[derive(errlanes::Rejection, Debug)]
/// #[rejection(code = "NOT_FOUND")]
/// #[error("the thing is missing")]
/// struct NotFound;
///
/// for entry in <NotFoundCode as RejectionCode>::CODES {
///     assert_eq!(entry.code, "NOT_FOUND");
///     assert_eq!(entry.description, Some("The thing is missing."));
/// }
/// ```
pub trait RejectionCode:
    Copy + Eq + std::hash::Hash + fmt::Debug + fmt::Display + Into<&'static str> + Send + Sync + 'static
{
    /// Every code a value of this type can resolve to — complete through
    /// `delegate`, `code_and_level_from`, and `#[lift(..)]`-forwarded
    /// variants; no duplicates (a diamond keeps its first occurrence);
    /// declaration order, depth-first.
    const CODES: &'static [CodeInfo];
}

/// Const helpers the derive uses to build a deduplicated catalogue.
///
/// They are trusted for Creusot and carry no contract. Each runs only during
/// constant evaluation, where a panic (an index out of bounds, an overflow, a
/// failed `assert!`) is a compile error in the crate that derives the
/// rejection, and Creusot's loop invariants cannot be written in a `const fn`.
#[doc(hidden)]
pub mod __catalogue {
    #[cfg(creusot)]
    use creusot_std::macros::trusted;

    use super::CodeInfo;

    #[cfg_attr(creusot, trusted)]
    const fn str_eq(a: &str, b: &str) -> bool {
        let (a, b) = (a.as_bytes(), b.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        let mut i = 0;
        while i < a.len() {
            if a[i] != b[i] {
                return false;
            }
            i += 1;
        }
        true
    }

    /// Whether `code` is already among the first `taken` distinct entries
    /// found by walking `parts` in order (used to implement first-wins).
    #[cfg_attr(creusot, trusted)]
    const fn seen_before(parts: &[&[CodeInfo]], part: usize, idx: usize) -> bool {
        let code = parts[part][idx].code;
        let mut p = 0;
        while p <= part {
            let end = if p == part { idx } else { parts[p].len() };
            let mut i = 0;
            while i < end {
                if str_eq(parts[p][i].code, code) {
                    return true;
                }
                i += 1;
            }
            p += 1;
        }
        false
    }

    /// Count of distinct `code`s across `parts`, first occurrence wins.
    #[cfg_attr(creusot, trusted)]
    pub const fn catalogue_len(parts: &[&[CodeInfo]]) -> usize {
        let mut n = 0;
        let mut p = 0;
        while p < parts.len() {
            let mut i = 0;
            while i < parts[p].len() {
                if !seen_before(parts, p, i) {
                    n += 1;
                }
                i += 1;
            }
            p += 1;
        }
        n
    }

    /// The distinct entries of `parts` in declaration order. `N` must equal
    /// [`catalogue_len`]; a mismatch is a const-eval (compile) error.
    #[cfg_attr(creusot, trusted)]
    pub const fn catalogue<const N: usize>(parts: &[&[CodeInfo]]) -> [CodeInfo; N] {
        assert!(catalogue_len(parts) == N, "catalogue length mismatch");
        let mut out = [CodeInfo {
            code: "",
            description: None,
        }; N];
        let mut n = 0;
        let mut p = 0;
        while p < parts.len() {
            let mut i = 0;
            while i < parts[p].len() {
                if !seen_before(parts, p, i) {
                    out[n] = parts[p][i];
                    n += 1;
                }
                i += 1;
            }
            p += 1;
        }
        out
    }

    /// The `code` of every entry, same order.
    #[cfg_attr(creusot, trusted)]
    pub const fn codes_of<const N: usize>(entries: &[CodeInfo]) -> [&'static str; N] {
        assert!(entries.len() == N, "catalogue length mismatch");
        let mut out = [""; N];
        let mut i = 0;
        while i < N {
            out[i] = entries[i].code;
            i += 1;
        }
        out
    }
}

//! The [`lanes!`](crate::lanes) macro. It lives outside `profile` because that
//! module is marked `#[trusted]` for Creusot: an attribute macro on a module
//! makes a `#[macro_export]` macro inside it unreachable through `crate::`.

/// Select a subset of `Denied`, `Transient`, and `Fatal`, in any order.
#[macro_export]
macro_rules! lanes {
    ($($lane:ident),* $(,)?) => { $crate::lanes!(@acc [false, false, false] $($lane,)*) };

    (@acc [$d:expr, $t:expr, $f:expr]) => { $crate::profile::Profile<{ $d }, { $t }, { $f }> };
    (@acc [$d:expr, $t:expr, $f:expr] Denied, $($rest:ident,)*) => {
        $crate::lanes!(@acc [true, $t, $f] $($rest,)*)
    };
    (@acc [$d:expr, $t:expr, $f:expr] Transient, $($rest:ident,)*) => {
        $crate::lanes!(@acc [$d, true, $f] $($rest,)*)
    };
    (@acc [$d:expr, $t:expr, $f:expr] Fatal, $($rest:ident,)*) => {
        $crate::lanes!(@acc [$d, $t, true] $($rest,)*)
    };
    // Both diagnostics expand to a well-formed `Profile`, so the only error
    // reported is the message itself -- no follow-on `(): LaneProfile`.
    (@acc [$d:expr, $t:expr, $f:expr] Rejected, $($rest:ident,)*) => {
        $crate::profile::Profile<{{
            compile_error!(
                "`Rejected` is not a fault lane: it is selected by the carrier, not the \
                 profile. Use `Fail<YourRejection, lanes!(..)>` instead of \
                 `Fault<lanes!(Rejected, ..)>`."
            );
            $d
        }}, { $t }, { $f }>
    };
    (@acc [$d:expr, $t:expr, $f:expr] $other:ident, $($rest:ident,)*) => {
        $crate::profile::Profile<{{
            compile_error!(concat!(
                "unknown lane `",
                stringify!($other),
                "`: expected `Denied`, `Transient`, or `Fatal`"
            ));
            $d
        }}, { $t }, { $f }>
    };
}

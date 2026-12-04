//! The shape of an async service function. Creusot 0.15 does not translate
//! `async` ("async is not yet supported"), so this module is marked `#[trusted]`
//! for Creusot (on the `mod` item in `lib.rs`) and nothing in it is verified.
//! The decision it makes lives in the synchronous `add_loaded`, which is.

use errlanes::{Fail, Fault, lanes};
use errlanes_creusot_lower::Tagged;

use crate::{UpperRejection, add_loaded};

/// Stands for a repository read.
pub async fn load(value: u128) -> Result<Tagged, Fault<lanes!(Transient, Fatal)>> {
    Ok(Tagged { value, tag: 1 })
}

/// IO in the async shell, then the verified synchronous core.
pub async fn load_and_add(
    value: u128,
    b: Tagged,
) -> Result<Tagged, Fail<UpperRejection, lanes!(Transient, Fatal)>> {
    let loaded = load(value).await;
    add_loaded(loaded, b)
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    use super::*;

    /// Enough of an executor for futures that never wait.
    fn ready<F: Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        match pin!(future).poll(&mut cx) {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("future was not ready"),
        }
    }

    #[test]
    fn shell_calls_the_core() {
        let b = Tagged { value: 2, tag: 1 };
        assert_eq!(ready(load_and_add(1, b)).unwrap().value, 3);
        assert!(matches!(
            ready(load_and_add(u128::MAX, b)),
            Err(Fail::Rejected(UpperRejection::SumOverflow))
        ));
    }
}

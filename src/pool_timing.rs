//! Split a pool-backed read into pool-acquire time and statement time.
//!
//! A read handed a [`&Pool`](crate::db::Pool) waits for a connection and then
//! runs its statement. sqlx does both inside one future, so a span around the
//! read shows a single duration and cannot tell a starved pool from a slow
//! statement.
//!
//! With timing enabled, a [`OneTimeExecutor`](crate::OneTimeExecutor) built
//! from a pool acquires its connection explicitly and records two attributes
//! on the caller's current span:
//!
//! | attribute | value |
//! |---|---|
//! | [`POOL_ACQUIRE_US`] | microseconds spent in `Pool::acquire` |
//! | [`SQL_EXEC_US`] | microseconds from holding the connection until the statement's result is consumed or dropped |
//!
//! No span is created. The attributes are set through
//! `tracing_opentelemetry::OpenTelemetrySpanExt::set_attribute`, so the
//! caller's span does not have to declare them as fields.
//!
//! # One recording per span
//!
//! Only the first pool-backed statement executed under a span is timed. The
//! OpenTelemetry SDK appends an attribute on every write (it neither replaces
//! nor sums an existing key) and caps a span at 128 attributes, so recording
//! every statement would emit duplicate keys and could crowd out the span's
//! other attributes. Later statements under the same span take the untimed
//! path.
//!
//! A statement issued under a span the subscriber has disabled is recorded on
//! the nearest enabled ancestor, which then counts as that ancestor's first
//! statement.
//!
//! # Scope
//!
//! - Statements executed on an [`AtomicOperation`](crate::AtomicOperation)
//!   already hold a connection and are not timed.
//! - Beginning an operation (`Pool::begin`) is not timed.
//!
//! # Enabling
//!
//! Timing requires the `tracing-context` feature, a
//! `tracing_subscriber::Registry`-based subscriber with an OpenTelemetry
//! layer, and must be switched on via [`set_pool_timing_enabled`] (it is
//! disabled by default). Otherwise pool-backed reads are delegated to sqlx
//! untouched.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// Span attribute holding the microseconds spent acquiring a pool connection.
pub const POOL_ACQUIRE_US: &str = "es_entity.pool_acquire_us";

/// Span attribute holding the microseconds the statement held the connection.
pub const SQL_EXEC_US: &str = "es_entity.sql_exec_us";

static POOL_TIMING_ENABLED: AtomicBool = AtomicBool::new(false);

/// Globally enables or disables pool-acquire and statement timing (disabled
/// by default).
///
/// Intended to be set once at process startup from application configuration.
pub fn set_pool_timing_enabled(enabled: bool) {
    POOL_TIMING_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Whether pool-acquire and statement timing is currently enabled.
pub fn pool_timing_enabled() -> bool {
    POOL_TIMING_ENABLED.load(Ordering::Relaxed)
}

/// The right to record one pool-backed statement's timings on a span.
#[cfg(feature = "tracing-context")]
pub(crate) struct PoolTiming {
    span: tracing::Span,
}

#[cfg(feature = "tracing-context")]
struct Recorded;

#[cfg(feature = "tracing-context")]
impl PoolTiming {
    /// Claims the current span for one recording.
    ///
    /// Returns `None` when timing is disabled, when there is no current span,
    /// when the subscriber is not built on `tracing_subscriber::Registry`,
    /// or when a statement has already been recorded on the span.
    pub(crate) fn claim() -> Option<Self> {
        use tracing_subscriber::registry::LookupSpan as _;

        if !pool_timing_enabled() {
            return None;
        }
        let span = tracing::Span::current();
        span.with_subscriber(|(id, dispatch)| {
            let registry = dispatch.downcast_ref::<tracing_subscriber::Registry>()?;
            let previous = registry.span(id)?.extensions_mut().replace(Recorded);
            previous.is_none().then_some(())
        })
        .flatten()?;
        Some(Self { span })
    }

    pub(crate) fn record_acquire(&self, elapsed: Duration) {
        self.record(POOL_ACQUIRE_US, elapsed);
    }

    fn record(&self, key: &'static str, elapsed: Duration) {
        use tracing_opentelemetry::OpenTelemetrySpanExt as _;

        let micros = i64::try_from(elapsed.as_micros()).unwrap_or(i64::MAX);
        self.span.set_attribute(key, micros);
    }
}

/// Without the `tracing-context` feature there is nothing to record on, so no
/// value of this type can exist.
#[cfg(not(feature = "tracing-context"))]
pub(crate) enum PoolTiming {}

#[cfg(not(feature = "tracing-context"))]
impl PoolTiming {
    pub(crate) fn claim() -> Option<Self> {
        None
    }

    pub(crate) fn record_acquire(&self, _elapsed: Duration) {
        match *self {}
    }

    fn record(&self, _key: &'static str, _elapsed: Duration) {
        match *self {}
    }
}

impl PoolTiming {
    /// Starts timing a statement; the elapsed time is recorded when the
    /// returned guard is dropped.
    pub(crate) fn time_exec(&self) -> ExecTimer<'_> {
        ExecTimer {
            timing: self,
            started: Instant::now(),
        }
    }
}

/// Records [`SQL_EXEC_US`] on drop, so a failed or abandoned statement is
/// timed as well as a completed one.
pub(crate) struct ExecTimer<'a> {
    timing: &'a PoolTiming,
    started: Instant,
}

impl Drop for ExecTimer<'_> {
    fn drop(&mut self) {
        self.timing.record(SQL_EXEC_US, self.started.elapsed());
    }
}

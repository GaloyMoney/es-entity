#![cfg(feature = "tracing-context")]
//! Pool-backed reads record how long they waited for a connection apart from
//! how long the statement ran, once per span and only when switched on.

mod helpers;

use es_entity::{
    pool_timing::{POOL_ACQUIRE_US, SQL_EXEC_US, set_pool_timing_enabled},
    *,
};
use opentelemetry::{Value, trace::TracerProvider as _};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use tracing::Instrument as _;
use tracing_subscriber::layer::SubscriberExt as _;

use std::time::Duration;

use helpers::init_pool;

const SPAN: &str = "pool_read";

/// Serializes the tests in this binary: the timing and annotation toggles are
/// process-wide.
static TOGGLES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Holds the toggles for one test and restores the defaults (both off) on
/// drop, including when the test panics.
struct Toggles {
    _serialized: tokio::sync::MutexGuard<'static, ()>,
}

impl Toggles {
    async fn timing(enabled: bool) -> Self {
        let _serialized = TOGGLES.lock().await;
        set_pool_timing_enabled(enabled);
        Self { _serialized }
    }
}

impl Drop for Toggles {
    fn drop(&mut self) {
        set_pool_timing_enabled(false);
        sql_commenter::set_annotation_enabled(false);
    }
}

struct Telemetry {
    exporter: InMemorySpanExporter,
    provider: SdkTracerProvider,
    dispatch: tracing::Dispatch,
}

impl Telemetry {
    fn new() -> Self {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let dispatch = tracing::Dispatch::new(
            tracing_subscriber::registry()
                .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("pool-timing"))),
        );
        Self {
            exporter,
            provider,
            dispatch,
        }
    }

    /// Runs `work` under a fresh span named [`SPAN`] and returns that span as
    /// exported.
    async fn span_of<T>(self, work: impl Future<Output = T>) -> (T, SpanData) {
        let output = {
            let _default = tracing::dispatcher::set_default(&self.dispatch);
            work.instrument(tracing::info_span!("pool_read")).await
        };
        self.provider.force_flush().unwrap();
        let spans = self.exporter.get_finished_spans().unwrap();
        self.provider.shutdown().unwrap();
        let span = spans
            .into_iter()
            .find(|span| span.name == SPAN)
            .expect("the span around the read is exported");
        (output, span)
    }
}

fn values<'a>(span: &'a SpanData, key: &str) -> Vec<&'a Value> {
    span.attributes
        .iter()
        .filter(|attribute| attribute.key.as_str() == key)
        .map(|attribute| &attribute.value)
        .collect()
}

/// The single value recorded under `key`, in microseconds.
fn micros(span: &SpanData, key: &str) -> i64 {
    match values(span, key).as_slice() {
        [Value::I64(micros)] => *micros,
        other => panic!("expected exactly one i64 under {key}, got {other:?}"),
    }
}

fn assert_untimed(span: &SpanData) {
    assert!(values(span, POOL_ACQUIRE_US).is_empty());
    assert!(values(span, SQL_EXEC_US).is_empty());
}

#[tokio::test]
async fn pool_backed_statement_records_acquire_and_exec() -> anyhow::Result<()> {
    let _toggles = Toggles::timing(true).await;
    let pool = init_pool().await?;

    let (result, span) = Telemetry::new()
        .span_of(sqlx::query("SELECT pg_sleep(0.05)").execute(pool.into_executor()))
        .await;
    result?;

    assert!(micros(&span, POOL_ACQUIRE_US) >= 0);
    assert!(micros(&span, SQL_EXEC_US) >= 50_000);
    Ok(())
}

#[tokio::test]
async fn waiting_for_a_connection_counts_as_acquire_not_exec() -> anyhow::Result<()> {
    let _toggles = Toggles::timing(true).await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("PG_CON")?)
        .await?;

    let only_connection = pool.acquire().await?;
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        drop(only_connection);
    });

    let (result, span) = Telemetry::new()
        .span_of(sqlx::query("SELECT 1").execute(pool.into_executor()))
        .await;
    result?;
    release.await?;

    let acquire = micros(&span, POOL_ACQUIRE_US);
    let exec = micros(&span, SQL_EXEC_US);
    assert!(
        acquire >= 100_000,
        "the wait for the held connection is recorded as acquire time, got {acquire}us"
    );
    assert!(
        exec < acquire,
        "the statement itself is recorded apart from the wait: exec {exec}us, acquire {acquire}us"
    );
    Ok(())
}

#[tokio::test]
async fn single_row_fetch_is_timed() -> anyhow::Result<()> {
    let _toggles = Toggles::timing(true).await;
    let pool = init_pool().await?;

    let (one, span) = Telemetry::new()
        .span_of(sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(pool.into_executor()))
        .await;

    assert_eq!(one?, 1);
    assert!(micros(&span, POOL_ACQUIRE_US) >= 0);
    assert!(micros(&span, SQL_EXEC_US) >= 0);
    Ok(())
}

#[tokio::test]
async fn only_the_first_statement_under_a_span_is_recorded() -> anyhow::Result<()> {
    let _toggles = Toggles::timing(true).await;
    let pool = init_pool().await?;

    let (result, span) = Telemetry::new()
        .span_of(async {
            sqlx::query("SELECT 1")
                .execute(pool.into_executor())
                .await?;
            sqlx::query("SELECT pg_sleep(0.05)")
                .execute(pool.into_executor())
                .await?;
            sqlx::query_scalar::<_, i32>("SELECT 1")
                .fetch_one(pool.into_executor())
                .await
        })
        .await;
    result?;

    micros(&span, POOL_ACQUIRE_US);
    assert!(
        micros(&span, SQL_EXEC_US) < 50_000,
        "the later, slower statement does not overwrite or add to the first"
    );
    Ok(())
}

#[tokio::test]
async fn failed_statement_is_timed() -> anyhow::Result<()> {
    let _toggles = Toggles::timing(true).await;
    let pool = init_pool().await?;

    let (result, span) = Telemetry::new()
        .span_of(sqlx::query("SELECT 1 / 0").execute(pool.into_executor()))
        .await;

    assert!(result.is_err());
    micros(&span, POOL_ACQUIRE_US);
    micros(&span, SQL_EXEC_US);
    Ok(())
}

#[tokio::test]
async fn annotated_statement_is_timed() -> anyhow::Result<()> {
    let _toggles = Toggles::timing(true).await;
    sql_commenter::set_annotation_enabled(true);
    let pool = init_pool().await?;

    let (traceparent, span) = Telemetry::new()
        .span_of(async {
            let traceparent = sql_commenter::current_traceparent();
            sqlx::query_scalar::<_, i32>("SELECT 1")
                .fetch_one(pool.into_executor())
                .await
                .map(|_| traceparent)
        })
        .await;

    assert!(
        traceparent?.is_some(),
        "the statement ran with annotation active"
    );
    micros(&span, POOL_ACQUIRE_US);
    micros(&span, SQL_EXEC_US);
    Ok(())
}

#[tokio::test]
async fn nothing_is_recorded_unless_enabled() -> anyhow::Result<()> {
    let _toggles = Toggles::timing(false).await;
    let pool = init_pool().await?;

    let (result, span) = Telemetry::new()
        .span_of(sqlx::query("SELECT 1").execute(pool.into_executor()))
        .await;
    result?;

    assert_untimed(&span);
    Ok(())
}

#[tokio::test]
async fn statements_on_an_operation_are_not_timed() -> anyhow::Result<()> {
    let _toggles = Toggles::timing(true).await;
    let pool = init_pool().await?;

    let (result, span) = Telemetry::new()
        .span_of(async {
            let mut op = DbOp::init(&pool).await?;
            sqlx::query("SELECT 1").execute(op.as_executor()).await?;
            op.commit().await
        })
        .await;
    result?;

    assert_untimed(&span);
    Ok(())
}

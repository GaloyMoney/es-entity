mod entities;
mod helpers;

use entities::lookup::*;
use es_entity::*;
use sqlx::PgPool;

/// An entity with two nullable (`Option<T>`) columns:
/// - `locator: Option<String>` — partial unique index `WHERE locator IS NOT
///   NULL` (the lana shape), looked up with `find_by`;
/// - `group_id: Option<LookupGroupId>` — composite index `(group_id, id)`,
///   filtered with `list_for`, where `None` selects the NULL rows.
#[derive(EsRepo, Debug)]
#[es_repo(
    entity = "Lookup",
    columns(
        locator(ty = "Option<String>"),
        group_id(ty = "Option<LookupGroupId>", list_for)
    )
)]
pub struct Lookups {
    pool: PgPool,
}

impl Lookups {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::now_v7())
}

async fn seed(
    lookups: &Lookups,
    group_id: Option<LookupGroupId>,
    count: usize,
) -> anyhow::Result<Vec<uuid::Uuid>> {
    let mut ids = Vec::new();
    for _ in 0..count {
        let lookup = lookups
            .create(
                NewLookup::builder()
                    .maybe_locator(Some(unique("seed")))
                    .maybe_group_id(group_id)
                    .build(),
            )
            .await?;
        ids.push(uuid::Uuid::from(lookup.id));
    }
    ids.sort();
    Ok(ids)
}

struct Row {
    id: uuid::Uuid,
    group_id: Option<LookupGroupId>,
}

/// Walks every page of `list_for_group_id_by_id`.
async fn list_all(
    lookups: &Lookups,
    group_id: Option<LookupGroupId>,
    page_size: usize,
    direction: ListDirection,
) -> anyhow::Result<Vec<Row>> {
    let mut out = Vec::new();
    let mut after = None;
    loop {
        let ret = lookups
            .list_for_group_id_by_id(
                group_id,
                PaginatedQueryArgs {
                    first: page_size,
                    after,
                },
                direction,
            )
            .await?;
        let has_next_page = ret.has_next_page();
        out.extend(ret.entities().iter().map(|l| Row {
            id: uuid::Uuid::from(l.id),
            group_id: l.group_id,
        }));
        after = ret.into_end_cursor();
        if !has_next_page {
            return Ok(out);
        }
        assert!(after.is_some(), "has_next_page without end_cursor");
    }
}

/// `list_for(Some(v))` returns exactly the rows equal to `v` and
/// `list_for(None)` exactly the NULL rows, in id order, across several pages
/// in both directions. The table is shared with other tests, so the NULL
/// stream is narrowed to this test's rows before comparing order; every row
/// it returns must still have a NULL `group_id`.
#[tokio::test]
async fn list_for_option_column_value_and_null_filters() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let lookups = Lookups::new(pool);

    let group_a = LookupGroupId::new();
    let group_b = LookupGroupId::new();
    let a_ids = seed(&lookups, Some(group_a), 5).await?;
    let b_ids = seed(&lookups, Some(group_b), 3).await?;
    let null_ids = seed(&lookups, None, 7).await?;

    for direction in [ListDirection::Ascending, ListDirection::Descending] {
        let descending = matches!(direction, ListDirection::Descending);
        let ordered = |ids: &[uuid::Uuid]| {
            let mut ids = ids.to_vec();
            if descending {
                ids.reverse();
            }
            ids
        };

        for (group, expected) in [(group_a, &a_ids), (group_b, &b_ids)] {
            let rows = list_all(&lookups, Some(group), 2, direction).await?;
            assert!(rows.iter().all(|r| r.group_id == Some(group)));
            let got: Vec<_> = rows.iter().map(|r| r.id).collect();
            assert_eq!(got, ordered(expected), "{direction:?} group {group}");
        }

        let rows = list_all(&lookups, None, 3, direction).await?;
        assert!(
            rows.iter().all(|r| r.group_id.is_none()),
            "list_for(None) returned a row with a group"
        );
        let got: Vec<_> = rows
            .iter()
            .map(|r| r.id)
            .filter(|id| null_ids.contains(id))
            .collect();
        assert_eq!(got, ordered(&null_ids), "{direction:?} NULL rows");
        assert!(
            rows.iter()
                .all(|r| !a_ids.contains(&r.id) && !b_ids.contains(&r.id))
        );
    }

    Ok(())
}

/// `find_by` on an `Option<T>` column is looked up by `T` (`&str` for the
/// `Option<String>` locator, `LookupGroupId` for the `Option<LookupGroupId>`
/// group). It matches `col = $1`, so the NULL rows that sit in the table are
/// never returned, whatever is asked for.
#[tokio::test]
async fn find_by_option_column_takes_the_inner_type() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let lookups = Lookups::new(pool);

    let locator = unique("loc");
    let group = LookupGroupId::new();
    let created = lookups
        .create(
            NewLookup::builder()
                .maybe_locator(Some(locator.clone()))
                .maybe_group_id(Some(group))
                .build(),
        )
        .await?;
    // NULL-locator rows (in other groups) must never be found.
    for _ in 0..3 {
        lookups
            .create(
                NewLookup::builder()
                    .maybe_group_id(Some(LookupGroupId::new()))
                    .build(),
            )
            .await?;
    }

    assert_eq!(lookups.find_by_locator(&locator).await?.id, created.id);
    assert_eq!(
        lookups
            .maybe_find_by_locator(locator.as_str())
            .await?
            .map(|l| l.id),
        Some(created.id)
    );
    assert_eq!(lookups.find_by_group_id(group).await?.id, created.id);

    // An absent value is absent even though NULL rows exist.
    assert!(
        lookups
            .maybe_find_by_locator(unique("absent"))
            .await?
            .is_none()
    );
    assert!(lookups.maybe_find_by_locator("").await?.is_none());
    assert!(lookups.find_by_locator(unique("absent")).await.is_err());
    assert!(
        lookups
            .maybe_find_by_group_id(LookupGroupId::new())
            .await?
            .is_none()
    );

    Ok(())
}

/// A group nobody belongs to is empty, and is not confused with NULL.
#[tokio::test]
async fn list_for_option_column_unknown_group_is_empty() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let lookups = Lookups::new(pool);
    seed(&lookups, None, 2).await?;

    let rows = list_all(
        &lookups,
        Some(LookupGroupId::new()),
        5,
        ListDirection::Ascending,
    )
    .await?;
    assert!(rows.is_empty());
    Ok(())
}

// ── Query plans ────────────────────────────────────────────────────────────
//
// `enable_seqscan = off` turns "the planner chose an index" into "an index
// *can* serve this predicate": `IS NOT DISTINCT FROM` stays a Seq Scan even
// then (it is not an indexable operator), while `=` / `IS NULL` become an
// index qual. `enable_indexscan = off` also rules out walking the primary
// key and filtering, which the planner may prefer for an `ORDER BY id LIMIT`
// when the table is full of NULL rows; index-only and bitmap scans on the
// column's own index remain. The SQL literals below are the shapes the macro emits; they are
// pinned to the macro by the snapshot unit tests in
// `es-entity-macros/src/repo/{find_by_fn,list_for_fn}.rs`, so keep them in
// step.

async fn explain(
    pool: &PgPool,
    sql: &'static str,
    bind: impl FnOnce(
        sqlx::query::QueryAs<'_, sqlx::Postgres, (String,), sqlx::postgres::PgArguments>,
    ) -> sqlx::query::QueryAs<
        '_,
        sqlx::Postgres,
        (String,),
        sqlx::postgres::PgArguments,
    >,
) -> anyhow::Result<String> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL enable_indexscan = off")
        .execute(&mut *tx)
        .await?;
    // Test-only: `sql` is a `'static` literal from this file.
    let explain_sql = sqlx::AssertSqlSafe(format!("EXPLAIN {sql}"));
    let rows: Vec<(String,)> = bind(sqlx::query_as(explain_sql))
        .fetch_all(&mut *tx)
        .await?;
    tx.rollback().await?;
    Ok(rows
        .into_iter()
        .map(|(l,)| l)
        .collect::<Vec<_>>()
        .join("\n"))
}

/// `find_by_locator`: `locator = $1` is served by the partial unique index.
#[tokio::test]
async fn find_by_plan_uses_partial_unique_index() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let plan = explain(&pool, "SELECT id FROM lookups WHERE locator = $1", |q| {
        q.bind("some-locator")
    })
    .await?;
    assert!(
        plan.contains("Index Cond: ((locator)::text ="),
        "expected an index qual on locator, got plan:\n{plan}"
    );
    assert!(
        !plan.contains("Seq Scan"),
        "find_by must not seq scan, got plan:\n{plan}"
    );
    Ok(())
}

/// `list_for(Some(v))`: the value arm, first page, ascending.
#[tokio::test]
async fn list_for_value_arm_plan_uses_composite_index() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let plan = explain(
        &pool,
        "(SELECT group_id, id FROM lookups WHERE (group_id = $1) AND (id > $3) AND ($3 IS NOT NULL) ORDER BY id ASC LIMIT $2) UNION ALL (SELECT group_id, id FROM lookups WHERE (group_id = $1) AND ($3 IS NULL) ORDER BY id ASC LIMIT $2) ORDER BY id ASC LIMIT $2",
        |q| {
            q.bind(uuid::Uuid::now_v7())
                .bind(6i64)
                .bind(None::<uuid::Uuid>)
        },
    )
    .await?;
    assert!(
        plan.contains("Index Cond: (group_id ="),
        "expected an index qual on group_id, got plan:\n{plan}"
    );
    assert!(
        !plan.contains("Seq Scan"),
        "value arm must not seq scan, got plan:\n{plan}"
    );
    Ok(())
}

/// `list_for(None)`: the null arm, first page, ascending — no filter
/// parameter, so limit is `$1` and the cursor id `$2`.
#[tokio::test]
async fn list_for_null_arm_plan_uses_composite_index() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let plan = explain(
        &pool,
        "(SELECT group_id, id FROM lookups WHERE (group_id IS NULL) AND (id > $2) AND ($2 IS NOT NULL) ORDER BY id ASC LIMIT $1) UNION ALL (SELECT group_id, id FROM lookups WHERE (group_id IS NULL) AND ($2 IS NULL) ORDER BY id ASC LIMIT $1) ORDER BY id ASC LIMIT $1",
        |q| q.bind(6i64).bind(None::<uuid::Uuid>),
    )
    .await?;
    assert!(
        plan.contains("Index Cond: (group_id IS NULL)"),
        "expected an IS NULL index qual on group_id, got plan:\n{plan}"
    );
    assert!(
        !plan.contains("Seq Scan"),
        "null arm must not seq scan, got plan:\n{plan}"
    );
    Ok(())
}

/// Control: the shape the macro used to emit cannot use an index even with
/// sequential scans disabled. This is what makes the plan tests above able to
/// fail.
#[tokio::test]
async fn is_not_distinct_from_is_not_sargable() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let plan = explain(
        &pool,
        "SELECT id FROM lookups WHERE locator IS NOT DISTINCT FROM $1",
        |q| q.bind("some-locator"),
    )
    .await?;
    assert!(
        plan.contains("Seq Scan"),
        "expected IS NOT DISTINCT FROM to seq scan, got plan:\n{plan}"
    );
    Ok(())
}

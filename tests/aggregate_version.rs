//! The aggregate version: every write to a nested aggregate ends in one
//! statement on the root's index row that checks and bumps `version`,
//! rewrites the root's index columns and inserts the root's events.
//!
//! The fixture is a forgettable root (`AvRoot`) whose `total` index column is
//! derived from its nested children (`AvChild`), so a child-only change must
//! rewrite the root row. Tests observe the version through the column.

mod helpers;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use es_entity::*;

es_entity::entity_id! { AvRootId, AvChildId }

// ─── Child ──────────────────────────────────────────────────────────────
#[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[es_event(id = "AvChildId")]
pub enum AvChildEvent {
    Initialized {
        id: AvChildId,
        root_id: AvRootId,
        amount: i32,
    },
    AmountChanged {
        amount: i32,
    },
}

#[derive(EsEntity)]
pub struct AvChild {
    pub id: AvChildId,
    pub root_id: AvRootId,
    pub amount: i32,
    events: EntityEvents<AvChildEvent>,
}

impl AvChild {
    fn set_amount(&mut self, amount: i32) {
        self.amount = amount;
        self.events.push(AvChildEvent::AmountChanged { amount });
    }
}

impl TryFromEvents<AvChildEvent> for AvChild {
    fn try_from_events(events: EntityEvents<AvChildEvent>) -> Result<Self, EntityHydrationError> {
        let mut h = AvChild::hydrator();
        for event in events.iter_all() {
            match event {
                AvChildEvent::Initialized {
                    id,
                    root_id,
                    amount,
                } => {
                    h.id(*id).root_id(*root_id).amount(*amount);
                }
                AvChildEvent::AmountChanged { amount } => {
                    h.amount(*amount);
                }
            }
        }
        h.build(events)
    }
}

#[derive(Debug, Clone, bon::Builder)]
pub struct NewAvChild {
    pub root_id: AvRootId,
    pub amount: i32,
}

impl IntoEvents<AvChildEvent> for NewAvChild {
    type IdSource = FromRepo;

    fn into_events(
        self,
        builder: EntityEventsBuilder<AvChildEvent, FromRepo>,
    ) -> EntityEvents<AvChildEvent> {
        let id = builder.id();
        builder.initial_events([AvChildEvent::Initialized {
            id,
            root_id: self.root_id,
            amount: self.amount,
        }])
    }
}

// ─── Root ───────────────────────────────────────────────────────────────
#[derive(EsEvent, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[es_event(id = "AvRootId")]
pub enum AvRootEvent {
    Initialized {
        id: AvRootId,
        name: Forgettable<String>,
    },
    Touched,
}

#[derive(EsEntity)]
pub struct AvRoot {
    pub id: AvRootId,
    pub name: Forgettable<String>,
    events: EntityEvents<AvRootEvent>,

    #[es_entity(nested)]
    children: Nested<AvChild>,
}

impl AvRoot {
    /// The derived index column: read by the repo's `update` accessor, so it
    /// only stays current if a child-only write rewrites the root row.
    pub fn total(&self) -> i32 {
        self.children.iter_persisted().map(|c| c.amount).sum()
    }

    fn touch(&mut self) {
        self.events.push(AvRootEvent::Touched);
    }

    fn add_child(&mut self, amount: i32) {
        self.children.add_new(
            NewAvChild::builder()
                .root_id(self.id)
                .amount(amount)
                .build(),
        );
    }

    fn child_ids(&self) -> Vec<AvChildId> {
        let mut ids: Vec<_> = self.children.iter_persisted().map(|c| c.id).collect();
        ids.sort_by_key(|id| id.to_string());
        ids
    }

    fn set_child_amount(&mut self, id: AvChildId, amount: i32) {
        self.children
            .get_persisted_mut(&id)
            .expect("child exists")
            .set_amount(amount);
    }

    fn n_children(&self) -> usize {
        self.children.len_persisted()
    }
}

impl TryFromEvents<AvRootEvent> for AvRoot {
    fn try_from_events(events: EntityEvents<AvRootEvent>) -> Result<Self, EntityHydrationError> {
        let mut h = AvRoot::hydrator();
        for event in events.iter_all() {
            match event {
                AvRootEvent::Initialized { id, name } => {
                    h.id(*id).name(name.clone());
                }
                AvRootEvent::Touched => {}
            }
        }
        h.build(events)
    }
}

#[derive(Debug, Clone, bon::Builder)]
pub struct NewAvRoot {
    #[builder(into, default = "root".to_string())]
    pub name: String,
}

impl NewAvRoot {
    /// A new root has no children yet.
    pub fn total(&self) -> i32 {
        0
    }
}

impl IntoEvents<AvRootEvent> for NewAvRoot {
    type IdSource = FromRepo;

    fn into_events(
        self,
        builder: EntityEventsBuilder<AvRootEvent, FromRepo>,
    ) -> EntityEvents<AvRootEvent> {
        let id = builder.id();
        builder.initial_events([AvRootEvent::Initialized {
            id,
            name: Forgettable::new(self.name),
        }])
    }
}

#[derive(EsRepo, Debug)]
#[es_repo(
    entity = "AvRoot",
    tbl = "av_roots",
    events_tbl = "av_root_events",
    forgettable,
    delete = "soft",
    columns(total(ty = "i32", create(accessor = "total()"), update(accessor = "total()")))
)]
pub struct AvRoots {
    pool: PgPool,

    #[es_repo(nested)]
    children: AvChildren,
}

impl AvRoots {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool: pool.clone(),
            children: AvChildren::new(pool),
        }
    }

    /// A hand-written `es_query!` with `SELECT *`: the table's own `version`
    /// column comes along and must not clash with the tree's.
    async fn star_find(&self, id: AvRootId) -> Result<AvRoot, es_entity::RepoFault> {
        es_query!(
            entity = AvRoot,
            forgettable_tbl = "av_roots_forgettable_payloads",
            "SELECT * FROM av_roots WHERE id = $1",
            id as AvRootId
        )
        .fetch_optional(self.pool())
        .await?
        .ok_or_else(|| NotFound::new("AvRoot", Some("id"), format!("{id:?}")).into())
    }
}

#[derive(EsRepo, Debug)]
#[es_repo(
    entity = "AvChild",
    tbl = "av_children",
    events_tbl = "av_child_events",
    delete = "soft",
    columns(root_id(ty = "AvRootId", update(persist = false), parent))
)]
pub struct AvChildren {
    pool: PgPool,
}

impl AvChildren {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

// ─── helpers ────────────────────────────────────────────────────────────
async fn version_of(pool: &PgPool, id: AvRootId) -> anyhow::Result<i32> {
    Ok(
        sqlx::query_scalar::<_, i32>("SELECT version FROM av_roots WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await?,
    )
}

async fn total_of(pool: &PgPool, id: AvRootId) -> anyhow::Result<i32> {
    Ok(
        sqlx::query_scalar::<_, i32>("SELECT total FROM av_roots WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await?,
    )
}

/// A root with the given children, persisted and reloaded.
async fn seed(repo: &AvRoots, amounts: &[i32]) -> anyhow::Result<AvRoot> {
    let mut root = repo.create(NewAvRoot::builder().build()).await?;
    for amount in amounts {
        root.add_child(*amount);
    }
    repo.update(&mut root).await?;
    Ok(repo.find_by_id(root.id).await?)
}

#[track_caller]
fn assert_conflict<T>(res: Result<T, es_entity::RepoFault>) {
    match res {
        Err(es_entity::Fault::Transient(t)) => {
            assert_eq!(t.kind, es_entity::TransientKind::OptimisticConflict);
        }
        Err(other) => panic!("expected Transient(OptimisticConflict), got: {other:?}"),
        Ok(_) => panic!("expected Transient(OptimisticConflict), got Ok"),
    }
}

// ─── T1–T4: the version and the derived column ──────────────────────────
#[tokio::test]
async fn t1_create_stores_version_one() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());

    let root = repo.create(NewAvRoot::builder().build()).await?;
    assert_eq!(version_of(&pool, root.id).await?, 1);
    assert_eq!(total_of(&pool, root.id).await?, 0);
    Ok(())
}

#[tokio::test]
async fn t2_update_with_root_events_bumps_by_exactly_one() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let mut root = seed(&repo, &[1, 2, 3]).await?;
    let before = version_of(&pool, root.id).await?;

    root.touch();
    for id in root.child_ids() {
        root.set_child_amount(id, 10);
    }
    root.add_child(5);
    repo.update(&mut root).await?;

    assert_eq!(version_of(&pool, root.id).await?, before + 1);
    Ok(())
}

/// The lana-bank case: a child changes, the root has no event of its own, and
/// the derived column must still be rewritten.
#[tokio::test]
async fn t3_child_only_update_rewrites_the_derived_column() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let mut root = seed(&repo, &[1, 2]).await?;
    let before = version_of(&pool, root.id).await?;
    assert_eq!(total_of(&pool, root.id).await?, 3);

    let first = root.child_ids()[0];
    let old = root.children.get_persisted(&first).unwrap().amount;
    root.set_child_amount(first, 100);
    repo.update(&mut root).await?;

    assert_eq!(total_of(&pool, root.id).await?, 3 - old + 100);
    assert_eq!(version_of(&pool, root.id).await?, before + 1);
    Ok(())
}

/// A child created in this very update is injected into the parent during the
/// nested phase; the root statement runs after it, so the accessor sees it.
#[tokio::test]
async fn t4_a_child_created_in_this_update_is_visible_to_the_accessor() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let mut root = seed(&repo, &[1]).await?;
    let before = version_of(&pool, root.id).await?;

    root.add_child(41);
    repo.update(&mut root).await?;

    assert_eq!(total_of(&pool, root.id).await?, 42);
    assert_eq!(version_of(&pool, root.id).await?, before + 1);
    Ok(())
}

// ─── T5–T8 ──────────────────────────────────────────────────────────────
#[tokio::test]
async fn t5_write_skew_on_different_children_conflicts() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let root = seed(&repo, &[1, 2]).await?;
    let ids = root.child_ids();

    let mut a = repo.find_by_id(root.id).await?;
    let mut b = repo.find_by_id(root.id).await?;
    a.set_child_amount(ids[0], 10);
    b.set_child_amount(ids[1], 20);

    repo.update(&mut a).await?;
    assert_conflict(repo.update(&mut b).await);

    // None of the loser's writes survived: its child event was rolled back.
    let stored = repo.find_by_id(root.id).await?;
    let amounts: Vec<_> = stored
        .child_ids()
        .into_iter()
        .map(|id| stored.children.get_persisted(&id).unwrap().amount)
        .collect();
    let expected: Vec<_> = ids
        .iter()
        .map(|id| if *id == ids[0] { 10 } else { 2 })
        .collect();
    let mut amounts_sorted = amounts.clone();
    amounts_sorted.sort();
    let mut expected_sorted = expected.clone();
    expected_sorted.sort();
    assert_eq!(amounts_sorted, expected_sorted);
    assert_eq!(total_of(&pool, root.id).await?, stored.total());
    Ok(())
}

#[tokio::test]
async fn t6_write_skew_on_new_children_conflicts() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let root = seed(&repo, &[1]).await?;

    let mut a = repo.find_by_id(root.id).await?;
    let mut b = repo.find_by_id(root.id).await?;
    a.add_child(10);
    b.add_child(20);

    repo.update(&mut a).await?;
    assert_conflict(repo.update(&mut b).await);

    let stored = repo.find_by_id(root.id).await?;
    assert_eq!(stored.n_children(), 2, "only the winner's child exists");
    assert_eq!(total_of(&pool, root.id).await?, 11);
    Ok(())
}

#[tokio::test]
async fn t7_no_op_update_leaves_the_version_alone_also_on_a_stale_copy() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let root = seed(&repo, &[1]).await?;
    let version = version_of(&pool, root.id).await?;

    let mut stale = repo.find_by_id(root.id).await?;
    let mut writer = repo.find_by_id(root.id).await?;
    writer.touch();
    repo.update(&mut writer).await?;
    assert_eq!(version_of(&pool, root.id).await?, version + 1);

    // Nothing pending: no statement, so no conflict either.
    assert_eq!(repo.update(&mut stale).await?, 0);
    assert_eq!(version_of(&pool, root.id).await?, version + 1);
    Ok(())
}

#[tokio::test]
async fn t8_the_same_entity_is_updated_twice_in_one_operation() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());

    let mut op = repo.begin_op().await?;
    let mut root = repo
        .create_in_op(&mut op, NewAvRoot::builder().build())
        .await?;
    root.add_child(7);
    repo.update_in_op(&mut op, &mut root).await?;
    let first = root.child_ids()[0];
    root.set_child_amount(first, 9);
    repo.update_in_op(&mut op, &mut root).await?;
    root.touch();
    repo.update_in_op(&mut op, &mut root).await?;
    op.commit().await?;

    // create = 1, then three root statements.
    assert_eq!(version_of(&pool, root.id).await?, 4);
    assert_eq!(total_of(&pool, root.id).await?, 9);

    // And the in-memory copy is still current: one more write goes through.
    root.touch();
    repo.update(&mut root).await?;
    assert_eq!(version_of(&pool, root.id).await?, 5);
    Ok(())
}

// ─── T9–T10: update_all ─────────────────────────────────────────────────
#[tokio::test]
async fn t9_update_all_over_a_mix() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let mut with_events = seed(&repo, &[1]).await?;
    let mut child_only = seed(&repo, &[2]).await?;
    let clean = seed(&repo, &[3]).await?;
    let before: Vec<_> = {
        let mut v = Vec::new();
        for r in [&with_events, &child_only, &clean] {
            v.push(version_of(&pool, r.id).await?);
        }
        v
    };

    with_events.touch();
    let child = child_only.child_ids()[0];
    child_only.set_child_amount(child, 50);

    let mut batch = [with_events, child_only, clean];
    repo.update_all(&mut batch).await?;
    let [with_events, child_only, clean] = batch;

    assert_eq!(version_of(&pool, with_events.id).await?, before[0] + 1);
    assert_eq!(version_of(&pool, child_only.id).await?, before[1] + 1);
    assert_eq!(version_of(&pool, clean.id).await?, before[2]);
    assert_eq!(total_of(&pool, child_only.id).await?, 50);
    assert_eq!(total_of(&pool, clean.id).await?, 3);

    // The in-memory copies carry the new versions: they can be written again.
    let mut batch = [with_events, child_only, clean];
    batch[0].touch();
    batch[1].touch();
    repo.update_all(&mut batch).await?;
    assert_eq!(version_of(&pool, batch[0].id).await?, before[0] + 2);
    assert_eq!(version_of(&pool, batch[1].id).await?, before[1] + 2);
    Ok(())
}

#[tokio::test]
async fn t10_update_all_with_one_stale_root_fails_the_whole_call() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let mut fresh = seed(&repo, &[1]).await?;
    let mut stale = seed(&repo, &[1]).await?;

    let mut other = repo.find_by_id(stale.id).await?;
    other.touch();
    repo.update(&mut other).await?;
    let stale_version = version_of(&pool, stale.id).await?;
    let fresh_version = version_of(&pool, fresh.id).await?;

    fresh.touch();
    stale.touch();
    let mut batch = [fresh, stale];
    assert_conflict(repo.update_all(&mut batch).await);

    // The fresh root's write was rolled back with the call.
    assert_eq!(version_of(&pool, batch[0].id).await?, fresh_version);
    assert_eq!(version_of(&pool, batch[1].id).await?, stale_version);
    Ok(())
}

// ─── T11: a loaded root can be written after every read path ────────────
#[tokio::test]
async fn t11_every_read_path_yields_a_writable_root() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let seeded = seed(&repo, &[1, 2]).await?;
    let id = seeded.id;

    let mut expected = version_of(&pool, id).await?;

    let mut by_id = repo.find_by_id(id).await?;
    by_id.touch();
    repo.update(&mut by_id).await?;
    expected += 1;
    assert_eq!(version_of(&pool, id).await?, expected);

    let mut all = repo.find_all::<AvRoot>(&[id]).await?;
    let found = all.get_mut(&id).expect("loaded by find_all");
    found.touch();
    repo.update(found).await?;
    expected += 1;
    assert_eq!(version_of(&pool, id).await?, expected);

    let page = repo
        .list_by_id(
            es_entity::PaginatedQueryArgs {
                first: 1000,
                after: None,
            },
            es_entity::ListDirection::Descending,
        )
        .await?
        .into_page();
    let (Page::Last { entities: mut page }
    | Page::HasNext {
        entities: mut page, ..
    }) = page;
    let listed = page
        .iter_mut()
        .find(|r| r.id == id)
        .expect("listed in the first page");
    listed.touch();
    repo.update(listed).await?;
    expected += 1;
    assert_eq!(version_of(&pool, id).await?, expected);

    let mut starred = repo.star_find(id).await?;
    starred.touch();
    repo.update(&mut starred).await?;
    expected += 1;
    assert_eq!(version_of(&pool, id).await?, expected);

    Ok(())
}

// ─── T12: delete ────────────────────────────────────────────────────────
#[tokio::test]
async fn t12_delete_checks_the_version() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let root = seed(&repo, &[1]).await?;

    let stale = repo.find_by_id(root.id).await?;
    let mut writer = repo.find_by_id(root.id).await?;
    writer.touch();
    repo.update(&mut writer).await?;

    assert_conflict(repo.delete(stale).await);
    // The failed delete changed nothing.
    assert!(repo.find_by_id(root.id).await.is_ok());

    let fresh = repo.find_by_id(root.id).await?;
    repo.delete(fresh).await?;
    assert!(repo.find_by_id(root.id).await.is_err());
    Ok(())
}

// ─── T15: forget ────────────────────────────────────────────────────────
#[tokio::test]
async fn t15_forget_on_a_nested_root_bumps_the_version_and_fences_stale_copies()
-> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let repo = AvRoots::new(pool.clone());
    let root = seed(&repo, &[1]).await?;
    let before = version_of(&pool, root.id).await?;

    let stale = repo.find_by_id(root.id).await?;
    let to_forget = repo.find_by_id(root.id).await?;

    let mut forgotten = repo.forget(to_forget).await?;
    assert_eq!(version_of(&pool, root.id).await?, before + 1);

    // The returned entity carries the bumped version: it can be written.
    forgotten.touch();
    repo.update(&mut forgotten).await?;
    assert_eq!(version_of(&pool, root.id).await?, before + 2);

    // A copy loaded before the forget is stale.
    assert_conflict(repo.forget(stale).await);
    assert_eq!(version_of(&pool, root.id).await?, before + 2);
    Ok(())
}

// ─── Statement counts (S3–S5) ───────────────────────────────────────────
#[cfg(feature = "instrument")]
mod statement_counts {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::layer::SubscriberExt;

    #[derive(Clone, Default)]
    struct QueryEventCount(Arc<Mutex<usize>>);

    impl QueryEventCount {
        fn get(&self) -> usize {
            *self.0.lock().unwrap()
        }
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for QueryEventCount {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            if event.metadata().target() == "sqlx::query" {
                *self.0.lock().unwrap() += 1;
            }
        }
    }

    /// Run `f` and return the number of SQL statements it issued.
    macro_rules! count {
        ($body:expr) => {{
            let counter = QueryEventCount::default();
            let subscriber = tracing_subscriber::registry().with(counter.clone());
            let _guard = tracing::subscriber::set_default(subscriber);
            $body;
            counter.get()
        }};
    }

    /// S3: a root event plus a changed child: one root statement (version,
    /// columns and event together) and one child statement.
    #[tokio::test]
    async fn s3_root_event_plus_child_change_is_two_statements() -> anyhow::Result<()> {
        let pool = helpers::init_pool().await?;
        let repo = AvRoots::new(pool);
        let mut root = seed(&repo, &[1]).await?;
        root.touch();
        let child = root.child_ids()[0];
        root.set_child_amount(child, 5);

        // Counted inside an explicit operation: BEGIN is not logged, but the
        // standalone variant's COMMIT would be.
        let mut op = repo.begin_op().await?;
        let n = count!(repo.update_in_op(&mut op, &mut root).await?);
        op.commit().await?;
        assert_eq!(n, 2);
        Ok(())
    }

    /// S4: `update_all` over several roots with only child changes writes the
    /// root table with one statement, whatever the batch size.
    #[tokio::test]
    async fn s4_update_all_child_only_is_independent_of_batch_size() -> anyhow::Result<()> {
        let pool = helpers::init_pool().await?;
        let repo = AvRoots::new(pool);

        let mut counts = Vec::new();
        for size in [1usize, 5] {
            let mut batch = Vec::new();
            for _ in 0..size {
                let mut r = seed(&repo, &[1]).await?;
                let child = r.child_ids()[0];
                r.set_child_amount(child, 9);
                batch.push(r);
            }
            let mut op = repo.begin_op().await?;
            counts.push(count!(repo.update_all_in_op(&mut op, &mut batch).await?));
            op.commit().await?;
        }
        assert_eq!(counts[0], counts[1], "batch size must not add statements");
        assert_eq!(counts[0], 2, "one root statement + one child statement");
        Ok(())
    }

    /// S5: nothing pending issues no statement at all.
    #[tokio::test]
    async fn s5_no_op_update_issues_no_statement() -> anyhow::Result<()> {
        let pool = helpers::init_pool().await?;
        let repo = AvRoots::new(pool);
        let mut root = seed(&repo, &[1]).await?;

        let mut op = repo.begin_op().await?;
        let n = count!(repo.update_in_op(&mut op, &mut root).await?);
        op.commit().await?;
        assert_eq!(n, 0);
        Ok(())
    }
}

#![cfg(feature = "instrument")]
//! Proves nested batching composes to arbitrary depth: a three-level
//! parent -> child -> grandchild hierarchy, where the grandchild phase
//! (gathered *across every child of every parent* in one
//! `update_all_in_op` call on the top-level parent repo) collapses to a
//! single statement per grandchild repo fn, exactly like the one-level case
//! in `nested_batch_statement_count.rs`.
//!
//! The mechanism has no depth-specific code: `create_nested_*_in_op` /
//! `update_nested_*_in_op` always take `&mut [&mut P]` and the middle
//! (`GcChild`) repo's own `update_all_mut_in_op` runs its *own* nested phase
//! the same way any other bulk fn does — so this is exercising the exact
//! same generated code path as the one-level test, just nested one level
//! deeper.

mod helpers;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use es_entity::*;
use helpers::init_pool;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tracing_subscriber::layer::SubscriberExt;

es_entity::entity_id! { GcParentId, GcChildId, GcGrandchildId }

// ─── Grandchild ─────────────────────────────────────────────────────────
#[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[es_event(id = "GcGrandchildId")]
pub enum GcGrandchildEvent {
    Initialized {
        id: GcGrandchildId,
        child_id: GcChildId,
        note: String,
    },
    NoteUpdated {
        note: String,
    },
}

#[derive(EsEntity)]
pub struct GcGrandchild {
    pub id: GcGrandchildId,
    pub child_id: GcChildId,
    pub note: String,
    events: EntityEvents<GcGrandchildEvent>,
}

impl GcGrandchild {
    pub fn update_note(&mut self, note: impl Into<String>) {
        let note = note.into();
        self.note = note.clone();
        self.events.push(GcGrandchildEvent::NoteUpdated { note });
    }
}

impl TryFromEvents<GcGrandchildEvent> for GcGrandchild {
    fn try_from_events(
        events: EntityEvents<GcGrandchildEvent>,
    ) -> Result<Self, EntityHydrationError> {
        let mut hydrator = GcGrandchild::hydrator();
        for event in events.iter_all() {
            match event {
                GcGrandchildEvent::Initialized { id, child_id, note } => {
                    hydrator.id(*id).child_id(*child_id).note(note.clone());
                }
                GcGrandchildEvent::NoteUpdated { note } => {
                    hydrator.note(note.clone());
                }
            }
        }
        hydrator.build(events)
    }
}

#[derive(Debug, Clone, bon::Builder)]
pub struct NewGcGrandchild {
    pub child_id: GcChildId,
    #[builder(into)]
    pub note: String,
}

impl IntoEvents<GcGrandchildEvent> for NewGcGrandchild {
    type IdSource = FromRepo;

    fn into_events(
        self,
        builder: EntityEventsBuilder<GcGrandchildEvent, FromRepo>,
    ) -> EntityEvents<GcGrandchildEvent> {
        let id = builder.id();
        builder.initial_events(vec![GcGrandchildEvent::Initialized {
            id,
            child_id: self.child_id,
            note: self.note,
        }])
    }
}

// ─── Child ──────────────────────────────────────────────────────────────
#[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[es_event(id = "GcChildId")]
pub enum GcChildEvent {
    Initialized {
        id: GcChildId,
        parent_id: GcParentId,
    },
}

#[derive(EsEntity)]
pub struct GcChild {
    pub id: GcChildId,
    pub parent_id: GcParentId,
    events: EntityEvents<GcChildEvent>,

    #[es_entity(nested)]
    grandchildren: Nested<GcGrandchild>,
}

impl GcChild {
    pub fn add_grandchild(&mut self, new: NewGcGrandchild) {
        self.grandchildren.add_new(new);
    }

    pub fn update_grandchild_note(&mut self, note: impl Into<String>) {
        let note = note.into();
        let child = self
            .grandchildren
            .iter_persisted_mut()
            .next()
            .expect("child has a persisted grandchild");
        child.update_note(note);
    }

    pub fn n_grandchildren(&self) -> usize {
        self.grandchildren.len_persisted()
    }
}

impl TryFromEvents<GcChildEvent> for GcChild {
    fn try_from_events(events: EntityEvents<GcChildEvent>) -> Result<Self, EntityHydrationError> {
        let mut hydrator = GcChild::hydrator();
        for event in events.iter_all() {
            match event {
                GcChildEvent::Initialized { id, parent_id } => {
                    hydrator.id(*id).parent_id(*parent_id);
                }
            }
        }
        hydrator.build(events)
    }
}

#[derive(Debug, Clone, bon::Builder)]
pub struct NewGcChild {
    pub parent_id: GcParentId,
}

impl IntoEvents<GcChildEvent> for NewGcChild {
    type IdSource = FromRepo;

    fn into_events(
        self,
        builder: EntityEventsBuilder<GcChildEvent, FromRepo>,
    ) -> EntityEvents<GcChildEvent> {
        let id = builder.id();
        builder.initial_events(vec![GcChildEvent::Initialized {
            id,
            parent_id: self.parent_id,
        }])
    }
}

// ─── Parent ─────────────────────────────────────────────────────────────
#[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[es_event(id = "GcParentId")]
pub enum GcParentEvent {
    Initialized { id: GcParentId },
}

#[derive(EsEntity)]
pub struct GcParent {
    pub id: GcParentId,
    events: EntityEvents<GcParentEvent>,

    #[es_entity(nested)]
    children: Nested<GcChild>,
}

impl GcParent {
    pub fn add_child(&mut self, new: NewGcChild) {
        self.children.add_new(new);
    }

    pub fn persisted_children_mut(&mut self) -> impl Iterator<Item = &mut GcChild> {
        self.children.iter_persisted_mut()
    }
}

impl TryFromEvents<GcParentEvent> for GcParent {
    fn try_from_events(events: EntityEvents<GcParentEvent>) -> Result<Self, EntityHydrationError> {
        let mut hydrator = GcParent::hydrator();
        for event in events.iter_all() {
            match event {
                GcParentEvent::Initialized { id } => {
                    hydrator.id(*id);
                }
            }
        }
        hydrator.build(events)
    }
}

#[derive(Debug, Clone, bon::Builder)]
pub struct NewGcParent {}

impl IntoEvents<GcParentEvent> for NewGcParent {
    type IdSource = FromRepo;

    fn into_events(
        self,
        builder: EntityEventsBuilder<GcParentEvent, FromRepo>,
    ) -> EntityEvents<GcParentEvent> {
        let id = builder.id();
        builder.initial_events(vec![GcParentEvent::Initialized { id }])
    }
}

// ─── Repos ──────────────────────────────────────────────────────────────
#[derive(EsRepo, Debug)]
#[es_repo(
    entity = "GcGrandchild",
    tbl = "gc_grandchildren",
    events_tbl = "gc_grandchild_events",
    delete = "soft",
    columns(child_id(ty = "GcChildId", update(persist = false), parent))
)]
pub struct GcGrandchildren {
    pool: PgPool,
}

impl GcGrandchildren {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(EsRepo, Debug)]
#[es_repo(
    entity = "GcChild",
    tbl = "gc_children",
    events_tbl = "gc_child_events",
    delete = "soft",
    columns(parent_id(ty = "GcParentId", update(persist = false), parent))
)]
pub struct GcChildren {
    pool: PgPool,

    #[es_repo(nested)]
    grandchildren: GcGrandchildren,
}

impl GcChildren {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool: pool.clone(),
            grandchildren: GcGrandchildren::new(pool),
        }
    }
}

#[derive(EsRepo, Debug)]
#[es_repo(
    entity = "GcParent",
    tbl = "gc_parents",
    events_tbl = "gc_parent_events",
    delete = "soft"
)]
pub struct GcParents {
    pool: PgPool,

    #[es_repo(nested)]
    children: GcChildren,
}

impl GcParents {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool: pool.clone(),
            children: GcChildren::new(pool),
        }
    }
}

// ─── Span counting ──────────────────────────────────────────────────────
#[derive(Clone, Default)]
struct SpanCounts(Arc<Mutex<HashMap<String, usize>>>);

impl SpanCounts {
    fn count(&self, name: &str) -> usize {
        self.0.lock().unwrap().get(name).copied().unwrap_or(0)
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for SpanCounts {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _id: &tracing::span::Id,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        *self
            .0
            .lock()
            .unwrap()
            .entry(attrs.metadata().name().to_string())
            .or_insert(0) += 1;
    }
}

/// 2 parents x 2 children x 1 persisted grandchild each: mutating every
/// grandchild's note and adding a new grandchild under every child, then
/// flushing the whole tree through a single top-level `update_all_in_op`
/// call, should collapse the grandchild phase to one `update_all_mut` call
/// and one `create_all` call on the grandchild repo — not one per child
/// (there are 4 children) and not one per parent (there are 2).
#[tokio::test]
async fn grandchild_batching_composes_across_the_whole_tree() -> anyhow::Result<()> {
    let pool = init_pool().await?;
    let parents_repo = GcParents::new(pool.clone());
    let children_repo = GcChildren::new(pool);

    const N_PARENTS: usize = 2;
    const N_CHILDREN_PER_PARENT: usize = 2;

    let mut parent_ids = Vec::new();
    for _ in 0..N_PARENTS {
        let mut parent = parents_repo.create(NewGcParent::builder().build()).await?;
        let parent_id = parent.id;
        for _ in 0..N_CHILDREN_PER_PARENT {
            parent.add_child(NewGcChild::builder().parent_id(parent_id).build());
        }
        parents_repo.update(&mut parent).await?;
        parent_ids.push(parent_id);
    }

    // Give every persisted child one persisted grandchild, via the child
    // repo directly (children were just created above).
    let mut all_children = children_repo
        .find_all::<GcChild>(
            &sqlx::query_scalar!(
                "SELECT id AS \"id: GcChildId\" FROM gc_children WHERE parent_id = ANY($1) ORDER BY id",
                &parent_ids as &[GcParentId],
            )
            .fetch_all(&children_repo.pool().clone())
            .await?,
        )
        .await?;
    let mut children_vec: Vec<GcChild> = all_children.drain().map(|(_, c)| c).collect();
    assert_eq!(children_vec.len(), N_PARENTS * N_CHILDREN_PER_PARENT);
    for child in children_vec.iter_mut() {
        child.add_grandchild(
            NewGcGrandchild::builder()
                .child_id(child.id)
                .note("initial")
                .build(),
        );
    }
    children_repo.update_all(&mut children_vec).await?;

    // Reload the whole tree, mutate every grandchild's note and add a new
    // grandchild under every child, then flush it all through one
    // top-level `update_all_in_op` call.
    let mut loaded = parents_repo.find_all::<GcParent>(&parent_ids).await?;
    let mut batch: Vec<GcParent> = parent_ids
        .iter()
        .map(|id| loaded.remove(id).expect("parent was loaded"))
        .collect();

    for parent in batch.iter_mut() {
        for child in parent.persisted_children_mut() {
            assert_eq!(
                child.n_grandchildren(),
                1,
                "child should have its seeded grandchild"
            );
            child.update_grandchild_note("updated");
            child.add_grandchild(
                NewGcGrandchild::builder()
                    .child_id(child.id)
                    .note("new")
                    .build(),
            );
        }
    }

    let counts = SpanCounts::default();
    let subscriber = tracing_subscriber::registry().with(counts.clone());
    let _guard = tracing::subscriber::set_default(subscriber);

    parents_repo.update_all(&mut batch).await?;

    assert_eq!(
        counts.count("gc_grandchildren.update_all_mut"),
        1,
        "grandchild note updates across every child of every parent should collapse into one \
         gc_grandchildren.update_all_mut call"
    );
    assert_eq!(
        counts.count("gc_grandchildren.create_all"),
        1,
        "new grandchildren across every child of every parent should collapse into one \
         gc_grandchildren.create_all call"
    );
    // The child level itself batches too: one update_all_mut for the
    // (unchanged, but visited) persisted children, none of the old
    // per-entity fallbacks.
    assert_eq!(counts.count("gc_children.update"), 0);
    assert_eq!(counts.count("gc_grandchildren.update"), 0);

    // Functional correctness, not just statement counts.
    let reloaded = parents_repo.find_all::<GcParent>(&parent_ids).await?;
    for (_, mut parent) in reloaded {
        for child in parent.persisted_children_mut() {
            assert_eq!(
                child.n_grandchildren(),
                2,
                "one updated + one new grandchild"
            );
        }
    }

    Ok(())
}

/// T13: a change only three levels down still reaches the root statement: the
/// grandchild is written, the root's version is bumped, and a stale copy of
/// the parent loses the race.
#[tokio::test]
async fn grandchild_only_change_bumps_the_root_version() -> anyhow::Result<()> {
    let pool = init_pool().await?;
    let parents_repo = GcParents::new(pool.clone());

    let mut parent = parents_repo.create(NewGcParent::builder().build()).await?;
    let parent_id = parent.id;
    parent.add_child(NewGcChild::builder().parent_id(parent_id).build());
    parents_repo.update(&mut parent).await?;

    let mut parent = parents_repo.find_by_id(parent_id).await?;
    for child in parent.persisted_children_mut() {
        let child_id = child.id;
        child.add_grandchild(
            NewGcGrandchild::builder()
                .child_id(child_id)
                .note("first")
                .build(),
        );
    }
    parents_repo.update(&mut parent).await?;

    let version = |id: GcParentId| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i32>("SELECT version FROM gc_parents WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
        }
    };
    let before = version(parent_id).await?;

    let mut stale = parents_repo.find_by_id(parent_id).await?;
    let mut fresh = parents_repo.find_by_id(parent_id).await?;
    for child in fresh.persisted_children_mut() {
        child.update_grandchild_note("second");
    }
    parents_repo.update(&mut fresh).await?;
    assert_eq!(version(parent_id).await?, before + 1);

    for child in stale.persisted_children_mut() {
        child.update_grandchild_note("lost");
    }
    match parents_repo.update(&mut stale).await {
        Err(es_entity::Fault::Transient(t)) => {
            assert_eq!(t.kind, es_entity::TransientKind::OptimisticConflict)
        }
        other => panic!("expected an optimistic conflict, got ok={}", other.is_ok()),
    }
    assert_eq!(version(parent_id).await?, before + 1);
    Ok(())
}

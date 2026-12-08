mod entities;
mod helpers;

use entities::{order::*, profile::*, user::*};
use es_entity::*;
use sqlx::PgPool;

#[derive(EsRepo, Debug)]
#[es_repo(entity = "User", columns(name(ty = "String", list_for)))]
pub struct Users {
    pool: PgPool,
}

impl Users {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// `User` whose id comes from the caller, on the `users` tables.
mod caller_id {
    use es_entity::*;
    use sqlx::PgPool;

    use super::entities::user::{UserEvent, UserId};

    #[derive(EsEntity)]
    #[es_entity(event = "UserEvent")]
    pub struct CallerIdUser {
        pub id: UserId,
        events: EntityEvents<UserEvent>,
    }

    impl TryFromEvents<UserEvent> for CallerIdUser {
        fn try_from_events(events: EntityEvents<UserEvent>) -> Result<Self, EntityHydrationError> {
            let mut hydrator = CallerIdUser::hydrator();
            for event in events.iter_all() {
                if let UserEvent::Initialized { id, .. } = event {
                    hydrator.id(*id);
                }
            }
            hydrator.build(events)
        }
    }

    pub struct NewCallerIdUser {
        pub id: UserId,
        pub name: String,
    }

    impl NewCallerIdUser {
        pub fn new(id: UserId, name: impl Into<String>) -> Self {
            Self {
                id,
                name: name.into(),
            }
        }
    }

    impl IntoEvents<UserEvent> for NewCallerIdUser {
        type IdSource = FromCaller;

        fn into_events(
            self,
            builder: EntityEventsBuilder<UserEvent, FromCaller>,
        ) -> EntityEvents<UserEvent> {
            builder.initial_events(
                self.id,
                [UserEvent::Initialized {
                    id: self.id,
                    name: self.name,
                }],
            )
        }
    }

    #[derive(EsRepo)]
    #[es_repo(
        entity = "CallerIdUser",
        event = "UserEvent",
        id(ty = "UserId", source = caller),
        tbl = "users",
        events_tbl = "user_events",
        columns(name(ty = "String", update(persist = false)))
    )]
    pub struct Users {
        pub pool: PgPool,
    }
}

/// Profiles repo with custom accessors:
/// - `name`: field-path accessor (`data.name`) — accesses nested struct field
/// - `display_name`: method-call accessor (`display_name()`) — returns owned String
/// - `email`: direct field access — no custom accessor
#[derive(EsRepo, Debug)]
#[es_repo(
    entity = "Profile",
    columns(
        name(ty = "String", update(accessor = "data.name")),
        display_name(
            ty = "String",
            create(accessor = "display_name()"),
            update(accessor = "display_name()")
        ),
        email(ty = "String"),
    )
)]
pub struct Profiles {
    pool: PgPool,
}

impl Profiles {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// Same shape as the nested repo in tests/nested_entities.rs — used here
/// standalone to violate the hand-written `order_items_order_id_fkey` foreign
/// key through generated ops.
#[derive(EsRepo, Debug)]
#[es_repo(
    entity = "OrderItem",
    delete = "soft",
    columns(order_id(ty = "OrderId", update(persist = false), parent))
)]
pub struct OrderItems {
    pool: PgPool,
}

impl OrderItems {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// `{Entity}WriteError`'s `From<sqlx::Error>` dispatches on the constraint
/// that fired, so no derive could have written it — the generated type
/// bridges it to `errlanes::ClassifyFrom` itself, which is what keeps the
/// documented `.classify::<{Entity}WriteError>()` on a hand-written query
/// (book/src/repo-errors.md) compiling in every consumer. Checked here at
/// compile time, since it needs no database.
fn _hand_written_query_can_classify(
    result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>,
) -> Result<(), es_entity::RepoWriteError<UserConstraintViolation>> {
    use es_entity::errlanes::ResultExt;
    result.classify::<UserWriteError>()?;
    Ok(())
}

fn rejected(
    err: es_entity::RepoWriteError<ProfileConstraintViolation>,
) -> ProfileConstraintViolation {
    match err {
        Fail::Rejected(cv) => cv,
        other => panic!("expected Rejected, got {other:?}"),
    }
}

fn rejected_user(
    err: es_entity::RepoWriteError<caller_id::CallerIdUserConstraintViolation>,
) -> caller_id::CallerIdUserConstraintViolation {
    match err {
        Fail::Rejected(cv) => cv,
        other => panic!("expected Rejected, got {other:?}"),
    }
}

// ===========================================================================
// Constraint violation tests
// ===========================================================================

#[tokio::test]
async fn create_duplicate_email_returns_constraint_violation_with_value() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let profiles = Profiles::new(pool);

    let email = format!("unique_{}@test.com", ProfileId::new());

    let first = NewProfile::builder().name("First").email(&email).build();
    profiles.create(first).await?;

    let duplicate = NewProfile::builder().name("Second").email(&email).build();
    let err = match profiles.create(duplicate).await {
        Err(e) => e,
        Ok(_) => panic!("expected constraint violation"),
    };
    let cv = rejected(err);

    assert!(
        matches!(&cv, ProfileConstraintViolation::IdxProfilesEmail(c) if c.attempted.as_ref() == Some(&email))
    );
    assert!(!cv.to_string().contains(&email));
    assert!(
        std::error::Error::source(&cv)
            .unwrap()
            .source()
            .unwrap()
            .source()
            .unwrap()
            .is::<sqlx::Error>()
    );
    assert_eq!(cv.constraint_name(), "idx_profiles_email");
    assert!(matches!(
        &cv,
        ProfileConstraintViolation::IdxProfilesEmail(_)
    ));
    assert_eq!(cv.kind(), ConstraintKind::Unique);
    assert!(cv.is_unique());
    assert!(!cv.is_foreign_key());
    assert!(!cv.is_check());

    Ok(())
}

#[tokio::test]
async fn create_duplicate_id_returns_constraint_violation_with_value() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let users = caller_id::Users { pool };

    let id = UserId::new();

    let first = caller_id::NewCallerIdUser::new(id, "First");
    users.create(first).await?;

    let duplicate = caller_id::NewCallerIdUser::new(id, "Second");
    let err = match users.create(duplicate).await {
        Err(e) => e,
        Ok(_) => panic!("expected constraint violation"),
    };
    let cv = rejected_user(err);

    assert!(
        matches!(&cv, caller_id::CallerIdUserConstraintViolation::Pkey(c) if c.attempted == id)
    );
    assert_eq!(cv.constraint_name(), "users_pkey");
    assert!(matches!(
        &cv,
        caller_id::CallerIdUserConstraintViolation::Pkey(_)
    ));
    assert_eq!(cv.kind(), ConstraintKind::Unique);

    Ok(())
}

/// Regression test for the #196 combined index+events write: Postgres
/// interleaves the CTE (index insert) and main statement (events insert), so
/// for an intra-batch duplicate id either the index-table pkey or the
/// events-table `(id, sequence)` pkey may fire first. Both must classify as
/// the duplicate-id rejection — never `Transient`: a brand-new entity's
/// events always start at sequence 1, so this can only be a genuine
/// duplicate id, not a race.
#[tokio::test]
async fn create_all_intra_batch_duplicate_id_classifies_as_duplicate() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let users = caller_id::Users { pool };

    // Duplicate in different positions and batch sizes, in case the chosen
    // plan (and therefore which constraint fires first) varies with shape.
    for batch_size in [2usize, 5] {
        for dup_pos in [0usize, batch_size - 1] {
            let dup_id = UserId::new();
            let new_users: Vec<_> = (0..=batch_size)
                .map(|i| {
                    let id = if i == dup_pos || i == batch_size {
                        dup_id
                    } else {
                        UserId::new()
                    };
                    caller_id::NewCallerIdUser::new(id, format!("User{i}"))
                })
                .collect();

            let err = match users.create_all(new_users).await {
                Err(e) => e,
                Ok(_) => panic!("expected constraint violation"),
            };

            assert_eq!(err.lane(), Lane::Rejected, "got {err:?}");
            let cv = rejected_user(err);

            assert!(
                matches!(&cv, caller_id::CallerIdUserConstraintViolation::Pkey(c) if c.attempted == dup_id)
            );

            // The whole batch rolls back.
            assert!(users.find_by_id(dup_id).await.is_err());
        }
    }

    Ok(())
}

/// A `create_all` batch containing an id that already exists in the database
/// must classify the same way as the intra-batch case.
#[tokio::test]
async fn create_all_preexisting_duplicate_id_classifies_as_duplicate() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let users = caller_id::Users { pool };

    let id = UserId::new();
    users
        .create(caller_id::NewCallerIdUser::new(id, "First"))
        .await?;

    let new_users = vec![
        caller_id::NewCallerIdUser::new(UserId::new(), "Fresh"),
        caller_id::NewCallerIdUser::new(id, "Dup"),
    ];
    let err = match users.create_all(new_users).await {
        Err(e) => e,
        Ok(_) => panic!("expected constraint violation"),
    };

    assert_eq!(err.lane(), Lane::Rejected);
    let cv = rejected_user(err);

    assert!(
        matches!(&cv, caller_id::CallerIdUserConstraintViolation::Pkey(c) if c.attempted == id)
    );

    Ok(())
}

#[tokio::test]
async fn update_to_duplicate_email_returns_constraint_violation_with_value() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let profiles = Profiles::new(pool);

    let email_a = format!("update_a_{}@test.com", ProfileId::new());
    let email_b = format!("update_b_{}@test.com", ProfileId::new());

    let profile_a = NewProfile::builder().name("A").email(&email_a).build();
    profiles.create(profile_a).await?;

    let profile_b = NewProfile::builder().name("B").email(&email_b).build();
    let mut b = profiles.create(profile_b).await?;

    // Update B's email to A's email — should trigger constraint violation
    let _ = b.update_email(email_a.clone());
    let err = match profiles.update(&mut b).await {
        Err(e) => e,
        Ok(_) => panic!("expected constraint violation"),
    };
    let cv = rejected(err);

    assert!(
        matches!(&cv, ProfileConstraintViolation::IdxProfilesEmail(c) if c.attempted.as_ref() == Some(&email_a))
    );

    Ok(())
}

// ===========================================================================
// Non-unique constraint classification tests (foreign key / check)
// ===========================================================================

#[tokio::test]
async fn create_fk_violation_is_a_fatal_invariant() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let order_items = OrderItems::new(pool);

    // No such order exists — violates order_items_order_id_fkey.
    let item = NewOrderItem::builder()
        .order_id(OrderId::new())
        .product_name("Orphan")
        .quantity(1)
        .price(1.0)
        .build();
    let err = match order_items.create(item).await {
        Err(e) => e,
        Ok(_) => panic!("expected foreign key violation"),
    };
    assert_foreign_key_invariant(err);

    Ok(())
}

fn assert_foreign_key_invariant(err: es_entity::RepoFault) {
    let Fault::Fatal(fatal) = err else {
        panic!("expected Fatal(Invariant), got {err:?}")
    };
    assert_eq!(fatal.kind, FatalKind::Invariant);
    assert_eq!(
        fatal.context.as_deref(),
        Some("foreign key violation on order_items.order_items_order_id_fkey (order_id)")
    );
    let source = std::error::Error::source(&fatal).expect("sqlx error as source");
    assert!(source.is::<sqlx::Error>());
}

#[tokio::test]
async fn create_all_fk_violation_is_a_fatal_invariant() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let order_items = OrderItems::new(pool);

    let item = NewOrderItem::builder()
        .order_id(OrderId::new())
        .product_name("Orphan")
        .quantity(1)
        .price(1.0)
        .build();
    let err = match order_items.create_all(vec![item]).await {
        Err(e) => e,
        Ok(_) => panic!("expected foreign key violation"),
    };
    assert_foreign_key_invariant(err);

    Ok(())
}

#[tokio::test]
async fn create_check_violation_returns_constraint_violation() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let profiles = Profiles::new(pool);

    // Blank email violates the profiles_email_not_blank CHECK constraint.
    let profile = NewProfile::builder().name("Blank").email("").build();
    let err = match profiles.create(profile).await {
        Err(e) => e,
        Ok(_) => panic!("expected constraint violation"),
    };
    let cv = rejected(err);

    assert_eq!(cv.constraint_name(), "profiles_email_not_blank");
    assert!(matches!(&cv, ProfileConstraintViolation::EmailNotBlank(_)));
    assert_eq!(cv.kind(), ConstraintKind::Check);

    assert!(cv.is_check());
    assert!(!cv.is_unique());
    assert!(!cv.is_foreign_key());

    Ok(())
}

#[tokio::test]
async fn update_check_violation_returns_constraint_violation() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let profiles = Profiles::new(pool);

    let email = format!("check_{}@test.com", ProfileId::new());
    let profile = NewProfile::builder().name("Check").email(&email).build();
    let mut profile = profiles.create(profile).await?;

    let _ = profile.update_email(String::new());
    let err = match profiles.update(&mut profile).await {
        Err(e) => e,
        Ok(_) => panic!("expected constraint violation"),
    };
    let cv = rejected(err);

    assert_eq!(cv.constraint_name(), "profiles_email_not_blank");
    assert!(matches!(&cv, ProfileConstraintViolation::EmailNotBlank(_)));

    Ok(())
}

// ===========================================================================
// Not-found error tests — D2: missing is always Fatal(Invariant), never a
// rejection. `NotFound` (the fatal's source) carries the entity/column/value.
// ===========================================================================

#[tokio::test]
async fn find_by_id_not_found_is_fatal_invariant() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let users = Users::new(pool);

    let missing_id = UserId::new();
    let err = match users.find_by_id(missing_id).await {
        Err(e) => e,
        Ok(_) => panic!("expected a Fatal(Invariant) error"),
    };

    let fatal = match err {
        Fault::Fatal(fatal) => fatal,
        other => panic!("expected Fatal, got {other:?}"),
    };
    assert_eq!(fatal.kind, FatalKind::Invariant);

    let not_found = std::error::Error::source(&fatal)
        .and_then(|s| s.downcast_ref::<NotFound>())
        .expect("Fatal's source should be a NotFound");
    assert_eq!(not_found.column, Some("id"));
    let parsed: UserId = not_found.value.parse().expect("value parses as UserId");
    assert_eq!(parsed, missing_id);

    // maybe_find_by_id tolerates absence instead.
    assert!(users.maybe_find_by_id(missing_id).await?.is_none());

    Ok(())
}

#[tokio::test]
async fn find_by_name_not_found_is_fatal_invariant() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let users = Users::new(pool);

    let missing_name = format!("nonexistent_{}", UserId::new());
    let err = match users.find_by_name(&missing_name).await {
        Err(e) => e,
        Ok(_) => panic!("expected a Fatal(Invariant) error"),
    };

    let fatal = match err {
        Fault::Fatal(fatal) => fatal,
        other => panic!("expected Fatal, got {other:?}"),
    };
    let not_found = std::error::Error::source(&fatal)
        .and_then(|s| s.downcast_ref::<NotFound>())
        .expect("Fatal's source should be a NotFound");
    assert_eq!(not_found.column, Some("name"));
    assert!(
        not_found.value.contains(&missing_name),
        "NotFound's value should contain the name: got {}",
        not_found.value
    );

    assert!(users.maybe_find_by_name(&missing_name).await?.is_none());

    Ok(())
}

#[tokio::test]
async fn unknown_database_constraint_is_fatal_with_original_source() -> anyhow::Result<()> {
    let pool = helpers::init_pool().await?;
    let users = Users::new(pool.clone());
    let mut op = DbOp::init(&pool).await?;
    sqlx::query("ALTER TABLE users ADD CONSTRAINT v2_unknown_constraint CHECK (name <> 'v2-unknown-constraint-trigger') NOT VALID")
        .execute(op.as_executor()).await?;
    let new = NewUser::builder()
        .name("v2-unknown-constraint-trigger")
        .build();
    let error = users
        .create_in_op(&mut op, new)
        .await
        .err()
        .expect("check fails");
    let Fault::Fatal(fatal) = error else {
        panic!("unknown constraint must be fatal")
    };
    assert_eq!(fatal.kind, FatalKind::Invariant);
    assert_eq!(fatal.context.as_deref(), Some("v2_unknown_constraint"));
    let sql = std::error::Error::source(&fatal)
        .unwrap()
        .downcast_ref::<sqlx::Error>()
        .unwrap();
    assert_eq!(
        sql.as_database_error().unwrap().constraint(),
        Some("v2_unknown_constraint")
    );
    drop(op); // Transaction rollback removes the test-only constraint.
    Ok(())
}

mod composite {
    use super::entities::profile::*;
    use es_entity::*;
    use sqlx::PgPool;
    #[derive(EsRepo)]
    #[es_repo(
        entity = "Profile",
        tbl = "v2_profiles",
        events_tbl = "v2_profile_events",
        columns(
            name(ty = "String", update(accessor = "data.name")),
            email(ty = "String")
        )
    )]
    pub struct Profiles {
        pub pool: PgPool,
    }
}

#[tokio::test]
async fn composite_partial_index_preserves_typed_key_and_batch_uncertainty() -> anyhow::Result<()> {
    let profiles = composite::Profiles {
        pool: helpers::init_pool().await?,
    };
    let email = format!("composite-{}", ProfileId::new());
    let make = |name: &str| NewProfile::builder().name(name).email(&email).build();
    // Outside the predicate, duplicate key fields are allowed.
    profiles.create(make("inactive")).await?;
    profiles.create(make("inactive")).await?;
    profiles.create(make("active")).await?;
    let e = profiles
        .create(make("active"))
        .await
        .err()
        .expect("duplicate active identity");
    let Fail::Rejected(composite::ProfileConstraintViolation::ActiveIdentity(conflict)) = e else {
        panic!("wrong constraint")
    };
    assert!(!conflict.to_string().contains(&email));
    let attempted = conflict.attempted.unwrap();
    assert_eq!(attempted.name, "active");
    assert_eq!(attempted.email, email);
    let e = profiles
        .create_all(vec![make("active"), make("other")])
        .await
        .err()
        .expect("duplicate active identity");
    assert!(
        matches!(e, Fail::Rejected(composite::ProfileConstraintViolation::ActiveIdentity(c)) if c.attempted.is_none())
    );
    Ok(())
}

// ===========================================================================
// Explicitly-named primary key (robustness point 5: the catalog's own pkey
// name, not the `{table}_pkey` convention, must be threaded through both the
// generated enum and the create-path classifier).
// ===========================================================================

mod custom_pkey {
    use super::{caller_id::CallerIdUser, entities::user::*};
    use es_entity::*;
    use sqlx::PgPool;
    #[derive(EsRepo, Debug)]
    #[es_repo(
        entity = "CallerIdUser",
        event = "UserEvent",
        id(ty = "UserId", source = caller),
        tbl = "v2_widgets",
        events_tbl = "v2_widget_events",
        columns(name(ty = "String", update(persist = false)))
    )]
    pub struct Widgets {
        pub pool: PgPool,
    }
}

#[tokio::test]
async fn custom_named_pkey_attributes_the_id_under_its_own_constraint_name() -> anyhow::Result<()> {
    let widgets = custom_pkey::Widgets {
        pool: helpers::init_pool().await?,
    };

    let id = UserId::new();
    widgets
        .create(caller_id::NewCallerIdUser::new(id, "First"))
        .await?;

    let err = match widgets
        .create(caller_id::NewCallerIdUser::new(id, "Second"))
        .await
    {
        Err(e) => e,
        Ok(_) => panic!("expected constraint violation"),
    };
    let Fail::Rejected(cv) = err else {
        panic!("expected Rejected, got {err:?}")
    };

    // The variant is still the stable `Pkey`, but its diagnostics carry the
    // migration's own constraint name, not the `v2_widgets_pkey` convention.
    assert!(
        matches!(&cv, custom_pkey::CallerIdUserConstraintViolation::Pkey(c) if c.attempted == id)
    );
    assert_eq!(cv.constraint_name(), "v2_widgets_id_pk");

    // The same attribution must also work through `create_all`'s
    // detail-text lookup, which depends on the identical resolved name.
    let dup_id = UserId::new();
    let new_users = vec![
        caller_id::NewCallerIdUser::new(UserId::new(), "Fresh"),
        caller_id::NewCallerIdUser::new(dup_id, "Dup"),
        caller_id::NewCallerIdUser::new(dup_id, "Dup2"),
    ];
    let err = match widgets.create_all(new_users).await {
        Err(e) => e,
        Ok(_) => panic!("expected constraint violation"),
    };
    let Fail::Rejected(cv) = err else {
        panic!("expected Rejected, got {err:?}")
    };
    assert!(
        matches!(&cv, custom_pkey::CallerIdUserConstraintViolation::Pkey(c) if c.attempted == dup_id)
    );

    Ok(())
}

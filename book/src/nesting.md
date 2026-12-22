# Nesting

Building on the aggregate example from the previous chapter, let's implement the nested approach for our `Subscription` and `BillingPeriod` entities.
As discussed, this approach makes the aggregate relationship explicit in the type system and ensures all access to nested entities is moderated through the aggregate root.

## Setting up the Database Tables

First, we need to create the tables for both the parent (`Subscription`) and nested (`BillingPeriod`) entities:

```sql
-- The parent entity table
CREATE TABLE subscriptions (
  id UUID PRIMARY KEY,
  version INT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE subscription_events (
  id UUID NOT NULL REFERENCES subscriptions(id),
  sequence INT NOT NULL,
  event_type VARCHAR NOT NULL,
  event JSONB NOT NULL,
  context JSONB DEFAULT NULL,
  recorded_at TIMESTAMPTZ NOT NULL,
  UNIQUE(id, sequence)
);

-- The nested entity table
CREATE TABLE billing_periods (
  id UUID PRIMARY KEY,
  subscription_id UUID NOT NULL REFERENCES subscriptions(id),
  created_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE billing_period_events (
  id UUID NOT NULL REFERENCES billing_periods(id),
  sequence INT NOT NULL,
  event_type VARCHAR NOT NULL,
  event JSONB NOT NULL,
  context JSONB DEFAULT NULL,
  recorded_at TIMESTAMPTZ NOT NULL,
  UNIQUE(id, sequence)
);
```

Note how the nested `index` table (`billing_periods`) includes a foreign key to the parent.

The root's `index` table (`subscriptions`) also carries a `version INT NOT NULL` column. It is the aggregate's version, see [The Aggregate Version](#the-aggregate-version) below. Only the root has it: nested repos need no such column.

## Defining the Nested Entity

Let's start by implementing the `BillingPeriod` entity that will be nested inside `Subscription`.
There are no special requirements on the child `entity` and it can be setup just like always:

```rust
# extern crate es_entity;
# extern crate sqlx;
# extern crate serde;
# extern crate bon;
# extern crate tokio;
# extern crate anyhow;
use es_entity::*;
use serde::{Deserialize, Serialize};

es_entity::entity_id! {
    SubscriptionId,
    BillingPeriodId
}

#[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[es_event(id = "BillingPeriodId")]
pub enum BillingPeriodEvent {
    Initialized {
        id: BillingPeriodId,
        subscription_id: SubscriptionId,
    },
    LineItemAdded {
        amount: f64,
        description: String,
    },
    Closed,
}

#[derive(EsEntity)]
pub struct BillingPeriod {
    pub id: BillingPeriodId,
    pub subscription_id: SubscriptionId,
    pub is_current: bool,
    pub line_items: Vec<LineItem>,
    events: EntityEvents<BillingPeriodEvent>,
}

#[derive(Debug, Clone)]
pub struct LineItem {
    pub amount: f64,
    pub description: String,
}

impl BillingPeriod {
    pub fn add_line_item(&mut self, amount: f64, description: String) -> Idempotent<usize> {
        idempotency_guard!(
            self.events.iter_all().rev(),
            already_applied: BillingPeriodEvent::LineItemAdded { amount: a, description: d, .. }
                if a == &amount && d == &description
        );

        self.line_items.push(LineItem {
            amount,
            description: description.clone(),
        });

        self.events.push(BillingPeriodEvent::LineItemAdded {
            amount,
            description,
        });

        Idempotent::Executed(self.line_items.len())
    }

    pub fn close(&mut self) -> Idempotent<()> {
        idempotency_guard!(
            self.events.iter_all().rev(),
            already_applied: BillingPeriodEvent::Closed
        );

        self.is_current = false;
        self.events.push(BillingPeriodEvent::Closed);

        Idempotent::Executed(())
    }
}

impl TryFromEvents<BillingPeriodEvent> for BillingPeriod {
    fn try_from_events(events: EntityEvents<BillingPeriodEvent>) -> Result<Self, EntityHydrationError> {
        let mut hydrator = BillingPeriod::hydrator();
        hydrator.is_current(true);
        let mut line_items = Vec::new();

        for event in events.iter_all() {
            match event {
                BillingPeriodEvent::Initialized { id, subscription_id } => {
                    hydrator.id(*id).subscription_id(*subscription_id);
                }
                BillingPeriodEvent::LineItemAdded { amount, description } => {
                    line_items.push(LineItem {
                        amount: *amount,
                        description: description.clone(),
                    });
                }
                BillingPeriodEvent::Closed => {
                    hydrator.is_current(false);
                }
            }
        }

        hydrator.line_items(line_items);
        hydrator.build(events)
    }
}

#[derive(Debug, Clone, bon::Builder)]
pub struct NewBillingPeriod {
    pub id: BillingPeriodId,
    pub subscription_id: SubscriptionId,
}

impl IntoEvents<BillingPeriodEvent> for NewBillingPeriod {
    type IdSource = FromCaller;

    fn into_events(self, builder: EntityEventsBuilder<BillingPeriodEvent, FromCaller>) -> EntityEvents<BillingPeriodEvent> {
        builder.initial_events(
            self.id,
            vec![BillingPeriodEvent::Initialized {
                id: self.id,
                subscription_id: self.subscription_id,
            }],
        )
    }
}
```

## Defining the Parent Entity with Nested Children

Now let's implement the `Subscription` entity that will contain the nested `BillingPeriod` entities:

```rust
# extern crate es_entity;
# extern crate sqlx;
# extern crate serde;
# extern crate bon;
# extern crate tokio;
# extern crate anyhow;
# use es_entity::*;
# use serde::{Deserialize, Serialize};
#
# es_entity::entity_id! {
#     SubscriptionId,
#     BillingPeriodId
# }
#
# #[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
# #[serde(tag = "type", rename_all = "snake_case")]
# #[es_event(id = "BillingPeriodId")]
# pub enum BillingPeriodEvent {
#     Initialized {
#         id: BillingPeriodId,
#         subscription_id: SubscriptionId,
#     },
#     LineItemAdded {
#         amount: f64,
#         description: String,
#     },
#     Closed,
# }
#
# #[derive(EsEntity)]
# pub struct BillingPeriod {
#     pub id: BillingPeriodId,
#     pub subscription_id: SubscriptionId,
#     pub is_current: bool,
#     pub line_items: Vec<LineItem>,
#     events: EntityEvents<BillingPeriodEvent>,
# }
#
# #[derive(Debug, Clone)]
# pub struct LineItem {
#     pub amount: f64,
#     pub description: String,
# }
#
# impl BillingPeriod {
#     pub fn add_line_item(&mut self, amount: f64, description: String) -> Idempotent<usize> {
#         idempotency_guard!(
#             self.events.iter_all().rev(),
#             already_applied: BillingPeriodEvent::LineItemAdded { amount: a, description: d, .. }
#                 if a == &amount && d == &description
#         );
#
#         self.line_items.push(LineItem {
#             amount,
#             description: description.clone(),
#         });
#
#         self.events.push(BillingPeriodEvent::LineItemAdded {
#             amount,
#             description,
#         });
#
#         Idempotent::Executed(self.line_items.len())
#     }
#
#     pub fn close(&mut self) -> Idempotent<()> {
#         idempotency_guard!(
#             self.events.iter_all().rev(),
#             already_applied: BillingPeriodEvent::Closed
#         );
#
#         self.is_current = false;
#         self.events.push(BillingPeriodEvent::Closed);
#
#         Idempotent::Executed(())
#     }
# }
#
# impl TryFromEvents<BillingPeriodEvent> for BillingPeriod {
#     fn try_from_events(events: EntityEvents<BillingPeriodEvent>) -> Result<Self, EntityHydrationError> {
#         let mut hydrator = BillingPeriod::hydrator();
#         hydrator.is_current(true);
#         let mut line_items = Vec::new();
#
#         for event in events.iter_all() {
#             match event {
#                 BillingPeriodEvent::Initialized { id, subscription_id } => {
#                     hydrator.id(*id).subscription_id(*subscription_id);
#                 }
#                 BillingPeriodEvent::LineItemAdded { amount, description } => {
#                     line_items.push(LineItem {
#                         amount: *amount,
#                         description: description.clone(),
#                     });
#                 }
#                 BillingPeriodEvent::Closed => {
#                     hydrator.is_current(false);
#                 }
#             }
#         }
#
#         hydrator.line_items(line_items);
#         hydrator.build(events)
#     }
# }
#
# #[derive(Debug, Clone, bon::Builder)]
# pub struct NewBillingPeriod {
#     pub id: BillingPeriodId,
#     pub subscription_id: SubscriptionId,
# }
#
# impl IntoEvents<BillingPeriodEvent> for NewBillingPeriod {
#     type IdSource = FromCaller;
#     fn into_events(self, builder: EntityEventsBuilder<BillingPeriodEvent, FromCaller>) -> EntityEvents<BillingPeriodEvent> {
#         builder.initial_events(
#             self.id,
#             vec![BillingPeriodEvent::Initialized {
#                 id: self.id,
#                 subscription_id: self.subscription_id,
#             }],
#         )
#     }
# }
#[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[es_event(id = "SubscriptionId")]
pub enum SubscriptionEvent {
    Initialized { id: SubscriptionId },
    BillingPeriodStarted { period_id: BillingPeriodId },
}

#[derive(EsEntity)]
pub struct Subscription {
    pub id: SubscriptionId,
    current_period_id: Option<BillingPeriodId>,
    events: EntityEvents<SubscriptionEvent>,

    // The `#[es_entity(nested)]` attribute marks this field as containing nested entities.
    // It must be of type `Nested<T>`.
    // A nested field starts empty when hydrated.
    // The Repository will load the children after the parent as been hydrated.
    #[es_entity(nested)]
    billing_periods: Nested<BillingPeriod>,
}

impl Subscription {
    pub fn start_new_billing_period(&mut self) -> Idempotent<BillingPeriodId> {
        // Close the current billing period if there is one
        if let Some(current_id) = self.current_period_id {
            if let Some(current_period) = self.billing_periods.get_persisted_mut(&current_id) {
                current_period.close();
            }
        }

        // Create the new billing period
        let new_period = NewBillingPeriod {
            id: BillingPeriodId::new(),
            subscription_id: self.id,
        };

        let id = new_period.id;
        self.billing_periods.add_new(new_period);

        // Update the current period tracking
        self.current_period_id = Some(id);
        self.events.push(SubscriptionEvent::BillingPeriodStarted { period_id: id });

        Idempotent::Executed(id)
    }

    pub fn add_line_item_to_current_billing_period(&mut self, amount: f64, description: String) -> Idempotent<usize> {
        // Use the tracked current period ID to access the billing period directly
        if let Some(current_id) = self.current_period_id {
            if let Some(current_period) = self.billing_periods.get_persisted_mut(&current_id) {
                return current_period.add_line_item(amount, description);
            }
        }

        Idempotent::AlreadyApplied
    }
}

impl TryFromEvents<SubscriptionEvent> for Subscription {
    fn try_from_events(events: EntityEvents<SubscriptionEvent>) -> Result<Self, EntityHydrationError> {
        let mut hydrator = Subscription::hydrator();

        for event in events.iter_all() {
            match event {
                SubscriptionEvent::Initialized { id } => {
                    hydrator.id(*id);
                }
                SubscriptionEvent::BillingPeriodStarted { period_id } => {
                    hydrator.current_period_id(*period_id);
                }
            }
        }

        hydrator.build(events)
    }
}

#[derive(Debug, Clone, bon::Builder)]
pub struct NewSubscription {}

impl IntoEvents<SubscriptionEvent> for NewSubscription {
    type IdSource = FromRepo;

    fn into_events(self, builder: EntityEventsBuilder<SubscriptionEvent, FromRepo>) -> EntityEvents<SubscriptionEvent> {
        let id = builder.id();
        builder.initial_events(vec![SubscriptionEvent::Initialized { id }])
    }
}
```

The key points to note:
1. The `billing_periods` field is marked with `#[es_entity(nested)]`
2. The field type is `Nested<BillingPeriod>` which is a special container for nested entities
3. We use `add_new()` to add new nested entities
4. We mutate the children via `get_persisted_mut()`.
5. `BillingPeriods` uses `id(source = caller)` because the parent picks the child's id and records it in its own `BillingPeriodStarted` event.

Under the hood the `EsEntity` macro will create an implementation of the `Parent` trait:
```rust,ignore
pub trait Parent<T: EsEntity> {
    /// `NoDelete` or `SoftDelete`, taken from the nested field's type.
    type Delete;
    /// Drain children removed with `delete_persisted`.
    fn take_removed_children(&mut self) -> Vec<T>;
    fn new_children_mut(&mut self) -> &mut Vec<<T as EsEntity>::New>;
    fn iter_persisted_children_mut<'a>(&'a mut self) -> impl Iterator<Item = &'a mut T>
    where
        T: 'a;
    fn inject_children(&mut self, entities: impl IntoIterator<Item = T>);
}
```

for every field marked `#[es_entity(nested)]`.


## Setting up the Repositories

The repository setup is where the magic happens for nested entities.
We need to configure both the parent and child repositories with special attributes.
It is recommended to put both Repositories in the same file but only mark the parent one as `pub`.
This leverages the rust module system to enforce that the children cannot be accessed directly.

```rust
# extern crate es_entity;
# extern crate sqlx;
# extern crate serde;
# extern crate bon;
# extern crate tokio;
# extern crate anyhow;
# use es_entity::*;
# use serde::{Deserialize, Serialize};
#
# es_entity::entity_id! {
#     SubscriptionId,
#     BillingPeriodId
# }
#
# #[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
# #[serde(tag = "type", rename_all = "snake_case")]
# #[es_event(id = "BillingPeriodId")]
# pub enum BillingPeriodEvent {
#     Initialized {
#         id: BillingPeriodId,
#         subscription_id: SubscriptionId,
#     },
#     LineItemAdded {
#         amount: f64,
#         description: String,
#     },
#     Closed,
# }
#
# #[derive(EsEntity)]
# pub struct BillingPeriod {
#     pub id: BillingPeriodId,
#     pub subscription_id: SubscriptionId,
#     pub is_current: bool,
#     pub line_items: Vec<LineItem>,
#     events: EntityEvents<BillingPeriodEvent>,
# }
#
# #[derive(Debug, Clone)]
# pub struct LineItem {
#     pub amount: f64,
#     pub description: String,
# }
#
# impl BillingPeriod {
#     pub fn add_line_item(&mut self, amount: f64, description: String) -> Idempotent<usize> {
#         idempotency_guard!(
#             self.events.iter_all().rev(),
#             already_applied: BillingPeriodEvent::LineItemAdded { amount: a, description: d, .. }
#                 if a == &amount && d == &description
#         );
#
#         self.line_items.push(LineItem {
#             amount,
#             description: description.clone(),
#         });
#
#         self.events.push(BillingPeriodEvent::LineItemAdded {
#             amount,
#             description,
#         });
#
#         Idempotent::Executed(self.line_items.len())
#     }
#
#     pub fn close(&mut self) -> Idempotent<()> {
#         idempotency_guard!(
#             self.events.iter_all().rev(),
#             already_applied: BillingPeriodEvent::Closed
#         );
#
#         self.is_current = false;
#         self.events.push(BillingPeriodEvent::Closed);
#
#         Idempotent::Executed(())
#     }
# }
#
# impl TryFromEvents<BillingPeriodEvent> for BillingPeriod {
#     fn try_from_events(events: EntityEvents<BillingPeriodEvent>) -> Result<Self, EntityHydrationError> {
#         let mut hydrator = BillingPeriod::hydrator();
#         hydrator.is_current(true);
#         let mut line_items = Vec::new();
#
#         for event in events.iter_all() {
#             match event {
#                 BillingPeriodEvent::Initialized { id, subscription_id } => {
#                     hydrator.id(*id).subscription_id(*subscription_id);
#                 }
#                 BillingPeriodEvent::LineItemAdded { amount, description } => {
#                     line_items.push(LineItem {
#                         amount: *amount,
#                         description: description.clone(),
#                     });
#                 }
#                 BillingPeriodEvent::Closed => {
#                     hydrator.is_current(false);
#                 }
#             }
#         }
#
#         hydrator.line_items(line_items);
#         hydrator.build(events)
#     }
# }
#
# #[derive(Debug, Clone, bon::Builder)]
# pub struct NewBillingPeriod {
#     pub id: BillingPeriodId,
#     pub subscription_id: SubscriptionId,
# }
#
# impl IntoEvents<BillingPeriodEvent> for NewBillingPeriod {
#     type IdSource = FromCaller;
#     fn into_events(self, builder: EntityEventsBuilder<BillingPeriodEvent, FromCaller>) -> EntityEvents<BillingPeriodEvent> {
#         builder.initial_events(
#             self.id,
#             vec![BillingPeriodEvent::Initialized {
#                 id: self.id,
#                 subscription_id: self.subscription_id,
#             }],
#         )
#     }
# }
# #[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
# #[serde(tag = "type", rename_all = "snake_case")]
# #[es_event(id = "SubscriptionId")]
# pub enum SubscriptionEvent {
#     Initialized { id: SubscriptionId },
#     BillingPeriodStarted { period_id: BillingPeriodId },
# }
#
# #[derive(EsEntity)]
# pub struct Subscription {
#     pub id: SubscriptionId,
#     current_period_id: Option<BillingPeriodId>,
#     events: EntityEvents<SubscriptionEvent>,
#
#     #[es_entity(nested)]
#     billing_periods: Nested<BillingPeriod>,
# }
#
# impl TryFromEvents<SubscriptionEvent> for Subscription {
#     fn try_from_events(events: EntityEvents<SubscriptionEvent>) -> Result<Self, EntityHydrationError> {
#         let mut hydrator = Subscription::hydrator();
#
#         for event in events.iter_all() {
#             match event {
#                 SubscriptionEvent::Initialized { id } => {
#                     hydrator.id(*id);
#                 }
#                 SubscriptionEvent::BillingPeriodStarted { period_id } => {
#                     hydrator.current_period_id(*period_id);
#                 }
#             }
#         }
#
#         hydrator.build(events)
#     }
# }
#
# #[derive(Debug, Clone, bon::Builder)]
# pub struct NewSubscription {}
#
# impl IntoEvents<SubscriptionEvent> for NewSubscription {
#     type IdSource = FromRepo;
#     fn into_events(self, builder: EntityEventsBuilder<SubscriptionEvent, FromRepo>) -> EntityEvents<SubscriptionEvent> {
#         let id = builder.id();
#         builder.initial_events(vec![SubscriptionEvent::Initialized { id }])
#     }
# }
# fn main() {}
#[derive(EsRepo)]
#[es_repo(
    entity = "BillingPeriod", id(source = caller),
    columns(
        // The foreign key of the parent marked by `parent`.
        subscription_id(ty = "SubscriptionId", update(persist = false), parent)
    )
)]
// private struct
struct BillingPeriods {
    pool: sqlx::PgPool,
}

#[derive(EsRepo)]
#[es_repo(entity = "Subscription")]
pub struct Subscriptions {
    pool: sqlx::PgPool,

    // Mark this field as containing the nested repository
    #[es_repo(nested)]
    billing_periods: BillingPeriods,
}

impl Subscriptions {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self {
            pool: pool.clone(),
            billing_periods: BillingPeriods { pool },
        }
    }
}
```

The important configuration here:
1. The child repository (`BillingPeriods`) marks the foreign key column with `parent`.
2. The parent repository (`Subscriptions`) includes the child repository as a field marked with `#[es_repo(nested)]`

## Using Nested Entities

Now we can use our aggregate with full type safety and automatic loading of nested entities:

```rust
# extern crate es_entity;
# extern crate sqlx;
# extern crate serde;
# extern crate bon;
# extern crate tokio;
# extern crate anyhow;
# use es_entity::*;
# use serde::{Deserialize, Serialize};
# es_entity::entity_id! {
#     SubscriptionId,
#     BillingPeriodId
# }
# #[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
# #[serde(tag = "type", rename_all = "snake_case")]
# #[es_event(id = "BillingPeriodId")]
# pub enum BillingPeriodEvent {
#     Initialized {
#         id: BillingPeriodId,
#         subscription_id: SubscriptionId,
#     },
#     LineItemAdded {
#         amount: f64,
#         description: String,
#     },
#     Closed,
# }
# #[derive(EsEntity)]
# pub struct BillingPeriod {
#     pub id: BillingPeriodId,
#     pub subscription_id: SubscriptionId,
#     pub is_current: bool,
#     pub line_items: Vec<LineItem>,
#     events: EntityEvents<BillingPeriodEvent>,
# }
# #[derive(Debug, Clone)]
# pub struct LineItem {
#     pub amount: f64,
#     pub description: String,
# }
# impl BillingPeriod {
#     pub fn add_line_item(&mut self, amount: f64, description: String) -> Idempotent<usize> {
#         if !self.is_current {
#             unreachable!()
#         }
#         idempotency_guard!(
#             self.events.iter_all().rev(),
#             already_applied: BillingPeriodEvent::LineItemAdded { amount: a, description: d, .. }
#                 if a == &amount && d == &description
#         );
#         self.line_items.push(LineItem {
#             amount,
#             description: description.clone(),
#         });
#         self.events.push(BillingPeriodEvent::LineItemAdded {
#             amount,
#             description,
#         });
#         Idempotent::Executed(self.line_items.len())
#     }
#     pub fn close(&mut self) -> Idempotent<()> {
#         idempotency_guard!(
#             self.events.iter_all().rev(),
#             already_applied: BillingPeriodEvent::Closed
#         );
#         self.is_current = false;
#         self.events.push(BillingPeriodEvent::Closed);
#         Idempotent::Executed(())
#     }
# }
# impl TryFromEvents<BillingPeriodEvent> for BillingPeriod {
#     fn try_from_events(events: EntityEvents<BillingPeriodEvent>) -> Result<Self, EntityHydrationError> {
#         let mut hydrator = BillingPeriod::hydrator();
#         let mut line_items = Vec::new();
#         let mut is_current = true;
#         for event in events.iter_all() {
#             match event {
#                 BillingPeriodEvent::Initialized { id, subscription_id } => {
#                     hydrator.id(*id).subscription_id(*subscription_id);
#                 }
#                 BillingPeriodEvent::LineItemAdded { amount, description } => {
#                     line_items.push(LineItem {
#                         amount: *amount,
#                         description: description.clone(),
#                     });
#                 }
#                 BillingPeriodEvent::Closed => {
#                     is_current = false;
#                 }
#             }
#         }
#         hydrator.is_current(is_current).line_items(line_items);
#         hydrator.build(events)
#     }
# }
# #[derive(Debug, Clone, bon::Builder)]
# pub struct NewBillingPeriod {
#     pub id: BillingPeriodId,
#     pub subscription_id: SubscriptionId,
# }
# impl IntoEvents<BillingPeriodEvent> for NewBillingPeriod {
#     type IdSource = FromCaller;
#     fn into_events(self, builder: EntityEventsBuilder<BillingPeriodEvent, FromCaller>) -> EntityEvents<BillingPeriodEvent> {
#         builder.initial_events(
#             self.id,
#             vec![BillingPeriodEvent::Initialized {
#                 id: self.id,
#                 subscription_id: self.subscription_id,
#             }],
#         )
#     }
# }
# #[derive(EsEvent, Debug, Clone, Serialize, Deserialize)]
# #[serde(tag = "type", rename_all = "snake_case")]
# #[es_event(id = "SubscriptionId")]
# pub enum SubscriptionEvent {
#     Initialized { id: SubscriptionId },
#     BillingPeriodStarted { period_id: BillingPeriodId },
# }
# #[derive(EsEntity)]
# pub struct Subscription {
#     pub id: SubscriptionId,
#     current_period_id: Option<BillingPeriodId>,
#     events: EntityEvents<SubscriptionEvent>,
#     #[es_entity(nested)]
#     billing_periods: Nested<BillingPeriod>,
# }
# impl Subscription {
#     pub fn start_new_billing_period(&mut self) -> Idempotent<BillingPeriodId> {
#         if let Some(current_id) = self.current_period_id {
#             if let Some(current_period) = self.billing_periods.get_persisted_mut(&current_id) {
#                 current_period.close();
#             }
#         }
#         let new_period = NewBillingPeriod {
#             id: BillingPeriodId::new(),
#             subscription_id: self.id,
#         };
#         let id = new_period.id;
#         self.billing_periods.add_new(new_period);
#         self.current_period_id = Some(id);
#         self.events.push(SubscriptionEvent::BillingPeriodStarted { period_id: id });
#         Idempotent::Executed(id)
#     }
#     pub fn add_line_item_to_current_billing_period(&mut self, amount: f64, description: String) -> Idempotent<usize> {
#         if let Some(current_id) = self.current_period_id {
#             if let Some(current_period) = self.billing_periods.get_persisted_mut(&current_id) {
#                 return current_period.add_line_item(amount, description);
#             }
#         }
#         Idempotent::AlreadyApplied
#     }
#     pub fn current_billing_period(&self) -> Option<&BillingPeriod> {
#         self.current_period_id
#             .and_then(|id| self.billing_periods.get_persisted(&id))
#     }
# }
# impl TryFromEvents<SubscriptionEvent> for Subscription {
#     fn try_from_events(events: EntityEvents<SubscriptionEvent>) -> Result<Self, EntityHydrationError> {
#         let mut hydrator = Subscription::hydrator();
#         let mut current_period_id = None;
#         for event in events.iter_all() {
#             match event {
#                 SubscriptionEvent::Initialized { id } => {
#                     hydrator.id(*id);
#                 }
#                 SubscriptionEvent::BillingPeriodStarted { period_id } => {
#                     current_period_id = Some(*period_id);
#                 }
#             }
#         }
#         hydrator.maybe_current_period_id(current_period_id);
#         hydrator.build(events)
#     }
# }
# #[derive(Debug, Clone, bon::Builder)]
# pub struct NewSubscription {}
# impl IntoEvents<SubscriptionEvent> for NewSubscription {
#     type IdSource = FromRepo;
#     fn into_events(self, builder: EntityEventsBuilder<SubscriptionEvent, FromRepo>) -> EntityEvents<SubscriptionEvent> {
#         let id = builder.id();
#         builder.initial_events(vec![SubscriptionEvent::Initialized { id }])
#     }
# }
# #[derive(EsRepo)]
# #[es_repo(
#     entity = "BillingPeriod", id(source = caller),
#     columns(
#         subscription_id(ty = "SubscriptionId", update(persist = false), parent)
#     )
# )]
# pub struct BillingPeriods {
#     pool: sqlx::PgPool,
# }
# #[derive(EsRepo)]
# #[es_repo(entity = "Subscription")]
# pub struct Subscriptions {
#     pool: sqlx::PgPool,
#     #[es_repo(nested)]
#     billing_periods: BillingPeriods,
# }
# impl Subscriptions {
#     pub fn new(pool: sqlx::PgPool) -> Self {
#         Self {
#             pool: pool.clone(),
#             billing_periods: BillingPeriods { pool },
#         }
#     }
# }
# async fn init_pool() -> anyhow::Result<sqlx::PgPool> {
#     let pg_con = std::env::var("PG_CON").unwrap_or_else(|_| "postgres://user:password@localhost:5432/pg".to_string());
#     Ok(sqlx::PgPool::connect(&pg_con).await?)
# }
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let subscriptions = Subscriptions::new(init_pool().await?);

    // Create a new subscription
    let mut subscription = subscriptions.create(NewSubscription {}).await?;

    // Start a billing period
    subscription.start_new_billing_period();

    // Add some line items to the current period
    subscription.add_line_item_to_current_billing_period(
        100.0,
        "Monthly subscription fee".to_string()
    );
    subscription.add_line_item_to_current_billing_period(
        25.0,
        "Additional service charge".to_string()
    );

    // Persist all changes (both parent and nested entities)
    subscriptions.update(&mut subscription).await?;

    // Load the subscription - nested entities are automatically loaded
    let loaded = subscriptions.find_by_id(subscription.id).await?;

    // Access the current billing period
    if let Some(current_period) = loaded.current_billing_period() {
        println!("Current period has {} line items", current_period.line_items.len());
        for item in &current_period.line_items {
            println!("  - {}: ${}", item.description, item.amount);
        }
    }

    Ok(())
}
```

## Removing children

A plain `Nested<T>` only adds and mutates children.
To let the parent remove one of its persisted children as a domain operation,
give the field the `SoftDelete` mode as its second type argument and turn on the soft delete option on the child repo:

```rust,ignore
// child repo: the existing soft delete option, nothing new
#[derive(EsRepo)]
#[es_repo(
    entity = "BillingPeriod",
    delete = "soft",
    columns(subscription_id(ty = "SubscriptionId", update(persist = false), parent))
)]
struct BillingPeriods { pool: sqlx::PgPool }

// parent entity: the mode is the second type argument
#[es_entity(nested)]
billing_periods: Nested<BillingPeriod, SoftDelete>,

// parent command
self.billing_periods.delete_persisted(&billing_period_id);

// service: unchanged
subscriptions.update_in_op(op, &mut subscription).await?;
```

`delete_persisted` moves the child out of the persisted children and returns it (`None` if the id is not a persisted child),
so a final event can still be pushed on it:

```rust,ignore
if let Some(period) = self.billing_periods.delete_persisted(&id) {
    period.close();
}
```

The parent repo's ordinary `update` (or `update_all`) then deletes every removed child with the child repo's
[`delete_all_in_op`](./repo-delete.md#deleting-many-entities-at-once): any events staged on the removed children are persisted in the same statement
that flags them as deleted, and their own nested children are flagged too.
Removing any number of children adds one statement to the update.
Soft delete also erases forgettable data, so removing a nested child erases its forgettable payloads.

Both mistakes are compile errors:
- calling `delete_persisted` on a plain `Nested<T>` (the method does not exist), and
- using `Nested<T, SoftDelete>` when the child repo has no soft delete option (the parent repo derive fails, pointing at the child repo option).

A soft-deleted row keeps its unique keys, so removing a child and adding a new child with the same key in one update still violates the constraint.
As with every nested write, the children are drained before the write: if it fails, reload the parent.

## Benefits of the Nested Approach

This approach provides several key benefits:

1. **Type Safety**: The aggregate boundary is enforced at compile time
2. **Atomic Updates**: All changes to the aggregate are persisted together
3. **Automatic Loading**: When you load the parent, all nested entities are loaded automatically
4. **Encapsulation**: All access to nested entities goes through the aggregate root
5. **Consistency**: The parent entity can enforce invariants across all its children

## The Aggregate Version

The repo that declares `#[es_repo(nested)]` fields and has no `parent` column is the aggregate *root*. Every write to the aggregate (create, update, `update_all`, delete, forget) ends in exactly one statement on the root's `index` row. That one statement:

- checks that the row still has the `version` the entity was loaded with,
- bumps `version` by one,
- rewrites the root's `index` columns (so columns derived from children are current), and
- inserts the root's new events.

This makes the whole aggregate one consistency boundary. If another writer changed *any* part of the aggregate since you loaded it, even a different child, your write is rejected with a `Transient(OptimisticConflict)` fault and nothing of it is stored. Reload the aggregate and retry.

A few consequences:

- A change that only touches a child (or a grandchild) still writes the root row, so `index` columns that are computed from the children stay in step.
- An `update` with nothing to write issues no statement and leaves the version alone.
- Mid-level repos (nested, but with a `parent` column) carry no version of their own; they rewrite their columns when anything beneath them changed.
- Entities must come from the root's repo (`find_by_id`, `list_by_*`, `es_query!`, ...) for the version to be known.

Adding the column to an existing table:

```sql
ALTER TABLE subscriptions ADD COLUMN version INT NOT NULL DEFAULT 1;
```

## Performance Considerations

While nesting provides strong consistency guarantees, there are some performance implications to consider:

1. **Loading**: All nested entities are loaded when the parent is loaded. For aggregates with many children, this could impact performance.
2. **Updates**: All nested entities are checked for changes during updates, even if only one was modified.
3. **Memory**: The entire aggregate is held in memory, which could be significant for large aggregates.

For these reasons, it's important to keep aggregates small and focused on a specific consistency boundary.

## When to Use Nesting

Use the nested approach when:
- You have a true invariant that spans multiple entities
- The child entities have no meaning without the parent
- You need to enforce consistency rules across the relationship
- The number of child entities is reasonably bounded

Avoid nesting when:
- The relationship is merely associative
- Child entities can exist independently
- You expect unbounded growth in the number of children
- Performance requirements dictate more granular loading/updating

Remember, as discussed in the aggregates chapter, there are often alternative designs that can avoid the need for nesting while still maintaining consistency.

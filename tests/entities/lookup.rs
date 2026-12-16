#![allow(dead_code)]

use serde::{Deserialize, Serialize};

use es_entity::*;

es_entity::entity_id! { LookupId }
es_entity::entity_id! { LookupGroupId }

/// Two nullable columns: `locator` (partial unique index, `find_by`) and
/// `group_id` (composite index, `list_for`).
#[derive(EsEvent, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[es_event(id = "LookupId")]
pub enum LookupEvent {
    Initialized {
        id: LookupId,
        locator: Option<String>,
        group_id: Option<LookupGroupId>,
    },
}

#[derive(EsEntity)]
pub struct Lookup {
    pub id: LookupId,
    pub locator: Option<String>,
    pub group_id: Option<LookupGroupId>,

    events: EntityEvents<LookupEvent>,
}

impl TryFromEvents<LookupEvent> for Lookup {
    fn try_from_events(events: EntityEvents<LookupEvent>) -> Result<Self, EntityHydrationError> {
        let mut h = Lookup::hydrator();
        for event in events.iter_all() {
            match event {
                LookupEvent::Initialized {
                    id,
                    locator,
                    group_id,
                } => {
                    h.id(*id)
                        .maybe_locator(locator.clone())
                        .maybe_group_id(*group_id);
                }
            }
        }
        h.build(events)
    }
}

#[derive(Debug, bon::Builder)]
pub struct NewLookup {
    #[builder(into)]
    pub locator: Option<String>,
    #[builder(into)]
    pub group_id: Option<LookupGroupId>,
}

impl IntoEvents<LookupEvent> for NewLookup {
    type IdSource = FromRepo;

    fn into_events(
        self,
        builder: EntityEventsBuilder<LookupEvent, FromRepo>,
    ) -> EntityEvents<LookupEvent> {
        let id = builder.id();
        builder.initial_events([LookupEvent::Initialized {
            id,
            locator: self.locator,
            group_id: self.group_id,
        }])
    }
}

use darling::ToTokens;
use proc_macro2::TokenStream;
use quote::{TokenStreamExt, quote};

use super::{
    events_write::{EventSource, EventsInsert, ForgettablePayloads, SnapshotUpsert},
    options::*,
};

pub struct UpdateFn<'a> {
    in_op_only: bool,
    entity: &'a syn::Ident,
    id: &'a syn::Ident,
    event: &'a syn::Ident,
    table_name: &'a str,
    events_table_name: &'a str,
    event_ctx: bool,
    forgettable_table_name: Option<&'a str>,
    snapshot_table_name: Option<&'a str>,
    columns: &'a Columns,
    constraint_violation: syn::Ident,
    nested_fn_names: Vec<syn::Ident>,
    /// The root of a nested aggregate (see `RepositoryOptions::is_root`):
    /// its single statement also checks and bumps the aggregate `version`
    /// and is issued whenever anything below it changed.
    is_root: bool,
    post_persist_hook: bool,
    /// Whether the generated `update`/`update_in_op` can ever reject — see
    /// `RepositoryOptions::update_can_reject`. `false` narrows every
    /// generated signature (and the inner `__result` annotation) from
    /// `RepoWriteError<CV>` to the plain `es_entity::RepoFault`.
    update_can_reject: bool,
    /// The generated signatures' error type: `update_can_reject` folded with
    /// every nested child's shape, see `RepositoryOptions::update_error_ty`.
    write_error_ty: TokenStream,
    #[cfg(feature = "instrument")]
    repo_name_snake: String,
}

impl<'a> From<&'a RepositoryOptions> for UpdateFn<'a> {
    fn from(opts: &'a RepositoryOptions) -> Self {
        Self {
            in_op_only: opts.in_op_only(),
            entity: opts.entity(),
            id: opts.id(),
            event: opts.event(),
            constraint_violation: opts.constraint_violation(),
            columns: &opts.columns,
            table_name: opts.table_name(),
            events_table_name: opts.events_table_name(),
            event_ctx: opts.event_context_enabled(),
            forgettable_table_name: opts.forgettable_table_name(),
            snapshot_table_name: opts.snapshot_table_name(),
            nested_fn_names: opts
                .all_nested()
                .map(|f| f.update_nested_fn_name())
                .collect(),
            is_root: opts.is_root(),
            post_persist_hook: opts.post_persist_hook.is_some(),
            update_can_reject: opts.update_can_reject(),
            write_error_ty: opts.update_error_ty(),
            #[cfg(feature = "instrument")]
            repo_name_snake: opts.repo_name_snake_case(),
        }
    }
}

impl ToTokens for UpdateFn<'_> {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let entity = self.entity;
        let constraint_values = self.columns.constraint_values(entity, false);
        let constraint_violation = &self.constraint_violation;
        let table_name = self.table_name;
        let events_table_name = self.events_table_name;
        let write_error_ty = &self.write_error_ty;

        let (constraint_values_binding, reject_handling) = if self.update_can_reject {
            (
                constraint_values,
                quote! { .map_rejected(|r| r.with_attempted(__constraint_values)) },
            )
        } else {
            (quote! {}, quote! { .narrow_rejected() })
        };

        let nested = self.nested_fn_names.iter().map(|f| {
            quote! {
                self.#f(op, &mut [&mut *entity]).await.map_err(es_entity::LiftNestedWrite::<#constraint_violation>::lift_nested)?;
            }
        });

        // With index columns to persist, the index update and the event insert
        // are a single statement: the event insert reads from the `updated`
        // CTE, which forces the index write to happen first (preserving the
        // index-error-wins precedence of the previous two-statement form) and
        // supplies the id without re-binding it. Without index columns there
        // is nothing to combine, so the shared `persist_events` is used.
        let snapshot_upsert = self
            .snapshot_table_name
            .map(|table| SnapshotUpsert { table });

        // A repo with nested fields also writes its index row when only a
        // descendant changed (so columns derived from children stay current);
        // a root always has that statement, even without update columns, since
        // it carries the aggregate version.
        let is_root = self.is_root;
        let nested_repo = !self.nested_fn_names.is_empty();
        let combined = self.columns.updates_needed() || is_root;
        let has_new = quote! { __has_new_events };

        let persist_tokens = if combined {
            let assignments = self
                .columns
                .variable_assignments_for_update(syn::parse_quote! { entity });
            let column_updates = self.columns.sql_updates();
            let args = self.columns.update_query_args();

            let events_insert = EventsInsert::new(self.events_table_name, self.event_ctx);
            // `$1` is the id, then the columns; a root's version check is the
            // next placeholder, ahead of `now`.
            let version_p = args.len() + 1;
            let now_p = if is_root {
                version_p + 1
            } else {
                args.len() + 1
            };
            let source = EventSource::PerEntityCte {
                cte: "updated",
                offset_param: Some(now_p + 1),
            };
            let event_args = events_insert.arg_exprs(&source);
            let n_event_params = event_args.len();

            let (snap_gather, snap_cte, snap_args) = match &snapshot_upsert {
                Some(su) => {
                    let head_p = now_p + n_event_params;
                    let fp_p = head_p + 1;
                    let snap_p = fp_p + 1;
                    let first_p = snap_p + 1;
                    let cte = su.cte_per_entity(
                        "updated.id",
                        "FROM updated",
                        head_p,
                        fp_p,
                        snap_p,
                        first_p,
                        now_p,
                    );
                    let gather = su.gather_per_entity(
                        quote! { entity },
                        quote! { entity.events() },
                        self.entity,
                    );
                    let args = vec![
                        quote! { __snapshot_head },
                        quote! { <<#entity as es_entity::EsEntity>::Snapshot as es_entity::EsSnapshot>::FINGERPRINT },
                        quote! { __snapshot_json as Option<es_entity::RawJson> },
                        quote! { __snapshot_first },
                    ];
                    (gather, format!(", {cte}"), args)
                }
                None => (quote! {}, String::new(), Vec::new()),
            };

            let query = if is_root {
                let set = if column_updates.is_empty() {
                    "version = version + 1".to_string()
                } else {
                    format!("version = version + 1, {column_updates}")
                };
                // The event insert rides in its own CTE so the closing
                // one-row SELECT reports the outcome whether or not there are
                // events: `n_updated = 0` is a lost race (stale version or
                // vanished row).
                format!(
                    "WITH updated AS (UPDATE {} SET {} WHERE id = $1 AND version = ${} RETURNING id){}, \
                     inserted AS ({}) \
                     SELECT (SELECT COUNT(*) FROM updated) AS \"n_updated!\", \
                     (SELECT MAX(recorded_at) FROM inserted) AS recorded_at",
                    self.table_name,
                    set,
                    version_p,
                    snap_cte,
                    events_insert.sql(&source, now_p, now_p + 2),
                )
            } else {
                format!(
                    "WITH updated AS (UPDATE {} SET {} WHERE id = $1 RETURNING id){} {}",
                    self.table_name,
                    column_updates,
                    snap_cte,
                    events_insert.sql(&source, now_p, now_p + 2),
                )
            };

            // A write with no events of its own (only descendants changed)
            // must not touch the snapshot: it is a cache of the stream.
            let snapshot_gate = if nested_repo && snapshot_upsert.is_some() {
                quote! {
                    let (__snapshot, __snapshot_json) = if #has_new {
                        (__snapshot, __snapshot_json)
                    } else {
                        (None, None)
                    };
                }
            } else {
                quote! {}
            };

            let version_load = if is_root {
                quote! {
                    let __version = es_entity::AggregateVersion::loaded(entity.events())?;
                }
            } else {
                quote! {}
            };
            let version_arg = if is_root {
                quote! { __version, }
            } else {
                quote! {}
            };

            let gather = events_insert.gather_per_entity(quote! { entity.events() });

            // A leading comma only when there is a snapshot to bind — a
            // non-snapshot repo's query args are unaffected.
            let snap_args_prefixed = if snap_args.is_empty() {
                quote! {}
            } else {
                quote! { , #(#snap_args),* }
            };

            // Forgettable payloads are written to their own table, so they
            // stay a follow-up statement (still one fewer round trip than
            // before, where the index update was separate too).
            let snapshot_expr = snapshot_upsert
                .is_some()
                .then(|| quote! { __snapshot.as_ref() });
            let forgettable_code = match self.forgettable_table_name {
                Some(table) => ForgettablePayloads {
                    table,
                    id_type: self.id,
                    event_type: self.event,
                }
                .insert_per_entity(
                    quote! { entity.events() },
                    self.events_table_name,
                    snapshot_expr,
                ),
                None => quote! {},
            };

            if is_root {
                quote! {
                    use es_entity::errlanes::ResultExt as _;

                    #version_load
                    #assignments
                    #constraint_values_binding
                    #gather
                    #snap_gather
                    #snapshot_gate

                    let __row = sqlx::query!(
                        #query,
                        #(#args,)*
                        #version_arg
                        #(#event_args),*
                        #snap_args_prefixed
                    )
                        .fetch_one(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} seq conflict", #table_name)))
                        #reject_handling?;

                    // No row updated: the version we loaded at is stale, or the
                    // row is gone. Either way another writer got there first.
                    if __row.n_updated == 0 {
                        return Err(errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                            .with_context(format!("{} version conflict", #table_name))
                            .into());
                    }

                    #forgettable_code

                    es_entity::AggregateVersion::root_row_written(Self::extract_events(entity));
                    let recorded_at = __row.recorded_at;
                    let n_events = if #has_new {
                        let recorded_at = recorded_at
                            .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!("{} row vanished", #table_name))
                            )?;
                        Self::extract_events(entity).mark_new_events_persisted_at(recorded_at)
                    } else {
                        0
                    };
                }
            } else if nested_repo {
                quote! {
                    use es_entity::errlanes::ResultExt as _;

                    #assignments
                    #constraint_values_binding
                    #gather
                    #snap_gather
                    #snapshot_gate

                    let rows = sqlx::query!(
                        #query,
                        #(#args,)*
                        #(#event_args),*
                        #snap_args_prefixed
                    )
                        .fetch_all(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} seq conflict", #table_name)))
                        #reject_handling?;

                    #forgettable_code

                    // A mid-level repo rewrites its columns when only
                    // descendants changed; then there is no event row to read.
                    // With events, no row means the index row vanished.
                    let recorded_at = rows.first().map(|row| row.recorded_at);
                    let n_events = if #has_new {
                        let recorded_at = recorded_at
                            .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!("{} row vanished", #table_name))
                            )?;
                        Self::extract_events(entity).mark_new_events_persisted_at(recorded_at)
                    } else {
                        0
                    };
                }
            } else {
                quote! {
                    use es_entity::errlanes::ResultExt as _;

                    #assignments
                    #constraint_values_binding
                    #gather
                    #snap_gather

                    let rows = sqlx::query!(
                        #query,
                        #(#args,)*
                        #(#event_args),*
                        #snap_args_prefixed
                    )
                        .fetch_all(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} seq conflict", #table_name)))
                        #reject_handling?;

                    #forgettable_code

                    // There are new events (checked above), so the events insert
                    // produced a row unless the CTE's UPDATE matched nothing —
                    // i.e. the index row was deleted underneath us. Report that as
                    // a lost race, matching `update_all`, rather than leaking it as
                    // an internal `Sqlx(RowNotFound)`.
                    let recorded_at = rows
                        .first()
                        .map(|row| row.recorded_at)
                        .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!("{} row vanished", #table_name))
                        )?;
                    let n_events = Self::extract_events(entity).mark_new_events_persisted_at(recorded_at);
                }
            }
        } else if snapshot_upsert.is_some() {
            quote! {
                let __snapshot = <#entity as es_entity::HeadSnapshot>::capture(&*entity);
                // `persist_events` is a separate call, so there is no shared
                // `__snapshot_first` local in scope yet — recompute it before
                // the write moves new events into the persisted tail.
                let __snapshot_first = Self::extract_events(entity).entity_first_persisted_at();
                let n_events = {
                    let events = Self::extract_events(entity);
                    Self::classify_conflict(
                        self.persist_events(op, events, __snapshot.as_ref()).await,
                        #events_table_name,
                        || format!("{} seq conflict", #table_name),
                    )?
                };
                // `persist_events` reports only the count, not the
                // `recorded_at` it stamped new events with — recover it from
                // the entity itself for `compact_to_snapshot` below.
                let recorded_at = Self::extract_events(entity)
                    .entity_last_modified_at()
                    .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                            .with_context(format!("{} row vanished", #table_name))
                    )?;
            }
        } else {
            quote! {
                let n_events = {
                    let events = Self::extract_events(entity);
                    Self::classify_conflict(
                        self.persist_events(op, events).await,
                        #events_table_name,
                        || format!("{} seq conflict", #table_name),
                    )?
                };
            }
        };

        // A repo with nested fields keeps `recorded_at` optional (a write
        // with no events of its own has none); a snapshot is only written, and
        // so only compacted, when there are events.
        let recorded_at_expr = if combined && nested_repo {
            quote! { recorded_at.expect("a write with events has a recorded_at") }
        } else {
            quote! { recorded_at }
        };
        let compact_code = match &snapshot_upsert {
            Some(su) => {
                su.compact_per_entity(quote! { Self::extract_events(entity) }, recorded_at_expr)
            }
            None => quote! {},
        };

        // A clean entity whose loaded state had no matching snapshot (a
        // fingerprint change, or one that predates `snapshot` altogether)
        // gets one chance to refresh here before the no-op early return.
        let stale_refresh = self.snapshot_table_name.map(|_| {
            quote! {
                if Self::extract_events(entity).snapshot().is_none() {
                    self.__persist_snapshot_in_op(op, entity).await?;
                }
            }
        });

        #[cfg(feature = "instrument")]
        let (instrument_attr, record_id, error_recording) = {
            use convert_case::{Case, Casing};

            let entity_name = entity.to_string();
            let repo_name = &self.repo_name_snake;

            let id_ident = quote::format_ident!("{}_id", entity.to_string().to_case(Case::Snake));

            let span_name = format!("{}.update", repo_name);
            (
                quote! {
                    #[tracing::instrument(name = #span_name, skip_all, fields(entity = #entity_name, #id_ident = tracing::field::Empty, error = tracing::field::Empty, exception.message = tracing::field::Empty, exception.type = tracing::field::Empty))]
                },
                quote! {
                    tracing::Span::current().record(stringify!(#id_ident), tracing::field::display(&entity.id));
                },
                quote! {
                    if let Err(ref e) = __result {
                        tracing::Span::current().record("error", true);
                        tracing::Span::current().record("exception.message", tracing::field::display(e));
                        tracing::Span::current().record("exception.type", std::any::type_name_of_val(e));
                    }
                },
            )
        };
        #[cfg(not(feature = "instrument"))]
        let (instrument_attr, record_id, error_recording) = (quote! {}, quote! {}, quote! {});

        // With nested fields the write may carry no events of the entity's
        // own (only descendants changed): the hook sees only real persists.
        let post_persist_check = if self.post_persist_hook {
            let call = quote! {
                self.execute_post_persist_hook(op, &entity, entity.events().last_persisted(n_events)).await?;
            };
            if nested_repo {
                quote! { if n_events > 0 { #call } }
            } else {
                call
            }
        } else {
            quote! {}
        };

        // The pending-work check must run before the nested phase, which
        // drains new and removed children and marks child events persisted.
        let nested_and_guard = if nested_repo {
            let pending_decl = combined.then(|| {
                quote! { let __pending_nested = es_entity::EsEntity::__has_pending_nested(&*entity); }
            });
            let pending_cond = combined.then(|| quote! { && !__pending_nested });
            let child_only_refresh = (combined && stale_refresh.is_some()).then(|| {
                quote! { if !#has_new { #stale_refresh } }
            });
            quote! {
                #pending_decl
                #(#nested)*

                let __has_new_events = Self::extract_events(entity).any_new();
                if !__has_new_events #pending_cond {
                    #stale_refresh
                    return Ok(0);
                }
                #child_only_refresh
            }
        } else {
            quote! {
                #(#nested)*

                if !Self::extract_events(entity).any_new() {
                    #stale_refresh
                    return Ok(0);
                }
            }
        };

        let standalone = (!self.in_op_only).then(|| {
            quote! {
                pub async fn update(
                    &self,
                    entity: &mut #entity
                ) -> Result<usize, #write_error_ty> {
                    let mut op = self.begin_op().await?;
                    let res = self.update_in_op(&mut op, entity).await?;
                    op.commit().await?;
                    Ok(res)
                }
            }
        });

        tokens.append_all(quote! {
            #[inline(always)]
            fn extract_events<Entity, Event, Snapshot>(entity: &mut Entity) -> &mut es_entity::EntityEvents<Event, Snapshot>
            where
                Entity: es_entity::EsEntity<Event = Event, Snapshot = Snapshot>,
                Event: es_entity::EsEvent,
                Snapshot: es_entity::EsSnapshot,
            {
                entity.events_mut()
            }

            #standalone

            #instrument_attr
            pub async fn update_in_op<OP>(
                &self,
                op: &mut OP,
                entity: &mut #entity
            ) -> Result<usize, #write_error_ty>
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<usize, #write_error_ty> = async {
                    #record_id
                    #nested_and_guard

                    #persist_tokens

                    #post_persist_check

                    #compact_code

                    Ok(n_events)
                }.await;

                #error_recording
                __result
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proc_macro2::Span;
    use syn::Ident;

    #[test]
    fn update_fn() {
        let id = syn::parse_str("EntityId").unwrap();
        let entity = Ident::new("Entity", Span::call_site());

        let columns = Columns::new(
            &id,
            [Column::new(
                Ident::new("name", Span::call_site()),
                syn::parse_str("String").unwrap(),
            )],
        );

        let event = Ident::new("EntityEvent", Span::call_site());
        let update_fn = UpdateFn {
            in_op_only: false,
            entity: &entity,
            id: &id,
            event: &event,
            table_name: "entities",
            events_table_name: "entity_events",
            event_ctx: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            constraint_violation: syn::Ident::new("EntityConstraintViolation", Span::call_site()),
            columns: &columns,
            nested_fn_names: Vec::new(),
            is_root: false,
            post_persist_hook: false,
            update_can_reject: true,
            write_error_ty: quote! { es_entity::RepoWriteError<EntityConstraintViolation> },
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        update_fn.to_tokens(&mut tokens);

        let write_error_ty = quote! { es_entity::RepoWriteError<EntityConstraintViolation> };
        let expected = quote! {
            #[inline(always)]
            fn extract_events<Entity, Event, Snapshot>(entity: &mut Entity) -> &mut es_entity::EntityEvents<Event, Snapshot>
            where
                Entity: es_entity::EsEntity<Event = Event, Snapshot = Snapshot>,
                Event: es_entity::EsEvent,
                Snapshot: es_entity::EsSnapshot,
            {
                entity.events_mut()
            }

            pub async fn update(
                &self,
                entity: &mut Entity
            ) -> Result<usize, #write_error_ty> {
                let mut op = self.begin_op().await?;
                let res = self.update_in_op(&mut op, entity).await?;
                op.commit().await?;
                Ok(res)
            }

            pub async fn update_in_op<OP>(
                &self,
                op: &mut OP,
                entity: &mut Entity
            ) -> Result<usize, #write_error_ty>
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<usize, #write_error_ty> = async {
                    if !Self::extract_events(entity).any_new() {
                        return Ok(0);
                    }

                    use es_entity::errlanes::ResultExt as _;

                    let id = &entity.id;
                    let name = &entity.name;
                    let __constraint_values = EntityConstraintValues { id: Some((*id).clone()), name: Some((*name).clone()), };
                    let offset = entity.events().len_persisted();
                    let events_types = entity.events().new_event_types();
                    let serialized_events = entity.events().serialize_new_events();

                    let rows = sqlx::query!(
                        "WITH updated AS (UPDATE entities SET name = $2 WHERE id = $1 RETURNING id) INSERT INTO entity_events (id, recorded_at, sequence, event_type, event) SELECT updated.id, COALESCE($3, NOW()), ROW_NUMBER() OVER () + $4, unnested.event_type, unnested.event FROM updated CROSS JOIN UNNEST($5::TEXT[], $6::JSONB[]) AS unnested(event_type, event) RETURNING recorded_at",
                        id as &EntityId,
                        name as &String,
                        op.maybe_now(),
                        offset as i32,
                        &events_types,
                        serialized_events.as_slice() as &[es_entity::RawJson]
                    )
                        .fetch_all(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} seq conflict", "entities")))
                        .map_rejected(|r| r.with_attempted(__constraint_values))?;

                    let recorded_at = rows
                        .first()
                        .map(|row| row.recorded_at)
                        .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!("{} row vanished", "entities"))
                        )?;
                    let n_events = Self::extract_events(entity).mark_new_events_persisted_at(recorded_at);

                    Ok(n_events)
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    /// `update_can_reject: false` (the shape `RepositoryOptions::update_can_reject`
    /// computes for a repo with no constrained persisted column and no
    /// nested children) narrows every signature to the plain `RepoFault`
    /// instead of `RepoWriteError<CV>`.
    #[test]
    fn update_fn_cannot_reject_returns_repo_fault() {
        let id = syn::parse_str("EntityId").unwrap();
        let entity = Ident::new("Entity", Span::call_site());

        let mut columns = Columns::default();
        columns.set_id_column(&id);

        let event = Ident::new("EntityEvent", Span::call_site());
        let update_fn = UpdateFn {
            in_op_only: false,
            entity: &entity,
            id: &id,
            event: &event,
            table_name: "entities",
            events_table_name: "entity_events",
            event_ctx: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            constraint_violation: syn::Ident::new("EntityConstraintViolation", Span::call_site()),
            columns: &columns,
            nested_fn_names: Vec::new(),
            is_root: false,
            post_persist_hook: false,
            update_can_reject: false,
            write_error_ty: quote! { es_entity::RepoFault },
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        update_fn.to_tokens(&mut tokens);
        let out = tokens.to_string();

        assert!(
            out.contains("-> Result < usize , es_entity :: RepoFault >"),
            "expected every update signature to narrow to RepoFault, got: {out}"
        );
        assert!(
            !out.contains("RepoWriteError"),
            "RepoWriteError must not appear when update_can_reject is false: {out}"
        );
    }

    fn render(is_root: bool, with_columns: bool, nested: bool) -> String {
        let id = syn::parse_str("EntityId").unwrap();
        let entity = Ident::new("Entity", Span::call_site());
        let columns = if with_columns {
            Columns::new(
                &id,
                [Column::new(
                    Ident::new("name", Span::call_site()),
                    syn::parse_str("String").unwrap(),
                )],
            )
        } else {
            let mut columns = Columns::default();
            columns.set_id_column(&id);
            columns
        };
        let event = Ident::new("EntityEvent", Span::call_site());
        let update_fn = UpdateFn {
            in_op_only: false,
            entity: &entity,
            id: &id,
            event: &event,
            table_name: "entities",
            events_table_name: "entity_events",
            event_ctx: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            constraint_violation: syn::Ident::new("EntityConstraintViolation", Span::call_site()),
            columns: &columns,
            nested_fn_names: if nested {
                vec![Ident::new("update_nested_children", Span::call_site())]
            } else {
                Vec::new()
            },
            is_root,
            post_persist_hook: false,
            update_can_reject: true,
            write_error_ty: quote! { es_entity::RepoWriteError<EntityConstraintViolation> },
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };
        let mut tokens = TokenStream::new();
        update_fn.to_tokens(&mut tokens);
        tokens.to_string()
    }

    #[test]
    fn root_update_checks_and_bumps_the_version_in_one_statement() {
        for with_columns in [true, false] {
            let out = render(true, with_columns, true);
            assert!(out.contains("SET version = version + 1"), "{out}");
            assert!(out.contains("AND version = $"), "{out}");
            assert!(
                out.contains("inserted AS (INSERT INTO entity_events"),
                "{out}"
            );
            assert!(out.contains("AS \\\"n_updated!\\\""), "{out}");
            assert!(
                out.contains("AggregateVersion :: loaded (entity . events ())"),
                "{out}"
            );
            assert!(
                out.contains("AggregateVersion :: root_row_written"),
                "{out}"
            );
            assert!(out.contains("version conflict"), "{out}");
            // Asked before the nested phase, which drains the evidence.
            let pending = out.find("__has_pending_nested").expect("pending check");
            let nested_call = out.find("update_nested_children").expect("nested call");
            assert!(pending < nested_call, "{out}");
        }
    }

    #[test]
    fn root_without_update_columns_still_issues_the_root_statement() {
        let out = render(true, false, true);
        assert!(out.contains("sqlx :: query !"), "{out}");
        assert!(!out.contains("persist_events"), "{out}");
    }

    #[test]
    fn mid_level_and_flat_updates_carry_no_version() {
        for nested in [true, false] {
            let out = render(false, true, nested);
            assert!(!out.contains("version = version + 1"), "{out}");
            assert!(!out.contains("AggregateVersion"), "{out}");
            assert!(!out.contains("n_updated"), "{out}");
        }
    }

    #[test]
    fn mid_level_with_columns_rewrites_them_for_descendant_only_changes() {
        let out = render(false, true, true);
        assert!(out.contains("__pending_nested"), "{out}");
        // Without columns a mid-level repo has nothing to rewrite.
        let out = render(false, false, true);
        assert!(!out.contains("__pending_nested"), "{out}");
    }

    #[test]
    fn update_fn_no_columns() {
        let id = syn::parse_str("EntityId").unwrap();
        let entity = Ident::new("Entity", Span::call_site());

        let mut columns = Columns::default();
        columns.set_id_column(&id);

        let event = Ident::new("EntityEvent", Span::call_site());
        let update_fn = UpdateFn {
            in_op_only: false,
            entity: &entity,
            id: &id,
            event: &event,
            table_name: "entities",
            events_table_name: "entity_events",
            event_ctx: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            constraint_violation: syn::Ident::new("EntityConstraintViolation", Span::call_site()),
            columns: &columns,
            nested_fn_names: Vec::new(),
            is_root: false,
            post_persist_hook: false,
            update_can_reject: true,
            write_error_ty: quote! { es_entity::RepoWriteError<EntityConstraintViolation> },
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        update_fn.to_tokens(&mut tokens);

        let write_error_ty = quote! { es_entity::RepoWriteError<EntityConstraintViolation> };
        let expected = quote! {
            #[inline(always)]
            fn extract_events<Entity, Event, Snapshot>(entity: &mut Entity) -> &mut es_entity::EntityEvents<Event, Snapshot>
            where
                Entity: es_entity::EsEntity<Event = Event, Snapshot = Snapshot>,
                Event: es_entity::EsEvent,
                Snapshot: es_entity::EsSnapshot,
            {
                entity.events_mut()
            }

            pub async fn update(
                &self,
                entity: &mut Entity
            ) -> Result<usize, #write_error_ty> {
                let mut op = self.begin_op().await?;
                let res = self.update_in_op(&mut op, entity).await?;
                op.commit().await?;
                Ok(res)
            }

            pub async fn update_in_op<OP>(
                &self,
                op: &mut OP,
                entity: &mut Entity
            ) -> Result<usize, #write_error_ty>
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<usize, #write_error_ty> = async {
                    if !Self::extract_events(entity).any_new() {
                        return Ok(0);
                    }

                    let n_events = {
                        let events = Self::extract_events(entity);
                        Self::classify_conflict(
                            self.persist_events(op, events).await,
                            "entity_events",
                            || format!("{} seq conflict", "entities"),
                        )?
                    };

                    Ok(n_events)
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    /// A snapshot repo's `update_in_op` combines the index update, the
    /// snapshot upsert, and the events insert into one statement — the
    /// `snap AS (INSERT INTO ...)` CTE must be present — and compacts the
    /// entity in memory after persisting, via `compact_to_snapshot`.
    #[test]
    fn update_fn_with_snapshot_contains_the_snap_cte_and_compacts() {
        let id = syn::parse_str("EntityId").unwrap();
        let entity = Ident::new("Entity", Span::call_site());

        let columns = Columns::new(
            &id,
            [Column::new(
                Ident::new("name", Span::call_site()),
                syn::parse_str("String").unwrap(),
            )],
        );

        let event = Ident::new("EntityEvent", Span::call_site());
        let update_fn = UpdateFn {
            in_op_only: false,
            entity: &entity,
            id: &id,
            event: &event,
            table_name: "entities",
            events_table_name: "entity_events",
            event_ctx: false,
            forgettable_table_name: None,
            snapshot_table_name: Some("entity_snapshots"),
            constraint_violation: syn::Ident::new("EntityConstraintViolation", Span::call_site()),
            columns: &columns,
            nested_fn_names: Vec::new(),
            is_root: false,
            post_persist_hook: false,
            update_can_reject: true,
            write_error_ty: quote! { es_entity::RepoWriteError<EntityConstraintViolation> },
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        update_fn.to_tokens(&mut tokens);
        let out = tokens.to_string();

        assert!(
            out.contains("snap AS (INSERT INTO entity_snapshots"),
            "missing the snap CTE: {out}"
        );
        assert!(
            out.contains("compact_to_snapshot"),
            "missing the post-write compaction: {out}"
        );
        assert!(
            out.contains("es_entity :: HeadSnapshot > :: capture"),
            "missing the pre-statement capture() call: {out}"
        );
        assert_eq!(
            out.matches("sqlx :: query !").count(),
            1,
            "the snapshot write must not be a separate statement: {out}"
        );
    }

    /// A snapshot repo's `update_in_op`, called on a clean entity whose
    /// loaded state had no matching snapshot, refreshes it via the private
    /// re-snapshot helper instead of silently returning early forever.
    #[test]
    fn update_fn_with_snapshot_refreshes_a_stale_clean_entity() {
        let id = syn::parse_str("EntityId").unwrap();
        let entity = Ident::new("Entity", Span::call_site());
        let mut columns = Columns::default();
        columns.set_id_column(&id);

        let event = Ident::new("EntityEvent", Span::call_site());
        let update_fn = UpdateFn {
            in_op_only: false,
            entity: &entity,
            id: &id,
            event: &event,
            table_name: "entities",
            events_table_name: "entity_events",
            event_ctx: false,
            forgettable_table_name: None,
            snapshot_table_name: Some("entity_snapshots"),
            constraint_violation: syn::Ident::new("EntityConstraintViolation", Span::call_site()),
            columns: &columns,
            nested_fn_names: Vec::new(),
            is_root: false,
            post_persist_hook: false,
            update_can_reject: true,
            write_error_ty: quote! { es_entity::RepoWriteError<EntityConstraintViolation> },
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        update_fn.to_tokens(&mut tokens);
        let out = tokens.to_string();

        assert!(
            out.contains("if ! Self :: extract_events (entity) . any_new ()"),
            "missing the early-return guard: {out}"
        );
        assert!(
            out.contains(". snapshot () . is_none ()"),
            "missing the staleness check: {out}"
        );
        assert!(
            out.contains("self . __persist_snapshot_in_op (op , entity)"),
            "missing the refresh call: {out}"
        );
    }
}

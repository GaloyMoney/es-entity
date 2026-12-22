use darling::ToTokens;
use proc_macro2::TokenStream;
use quote::{TokenStreamExt, quote};

use super::{
    events_write::{EventSource, EventsInsert, ForgettablePayloads, SnapshotUpsert},
    options::*,
};

pub struct UpdateAllFn<'a> {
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
    /// The root of a nested aggregate: one more `version` array in the batch
    /// statement, checked and bumped for every kept entity.
    is_root: bool,
    post_persist_hook: bool,
    /// Whether the repo's own batch statement can reject — see
    /// `RepositoryOptions::update_can_reject`. `false` narrows the
    /// statement's classification with `narrow_rejected()`.
    update_can_reject: bool,
    /// The generated signatures' error type (and the inner `__result`
    /// annotation) of `update_all`/`update_all_in_op`/`update_all_mut_in_op`,
    /// see `RepositoryOptions::update_error_ty`.
    write_error_ty: TokenStream,
    #[cfg(feature = "instrument")]
    repo_name_snake: String,
}

impl<'a> From<&'a RepositoryOptions> for UpdateAllFn<'a> {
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

/// Which shape of parent collection a generated bulk-update function
/// operates on.
///
/// `update_all_in_op` is the top-level, caller-facing batch API: it owns a
/// contiguous `&mut [Entity]`. `update_all_mut_in_op` is the shape needed to
/// batch *nested children across many parents*: each parent owns its own
/// children (in its own `HashMap`), so gathering "every persisted child that
/// needs updating, across the whole parent batch" can only ever produce
/// scattered `&mut Entity` borrows, never a contiguous slice. It accepts
/// `impl IntoIterator<Item = &mut Entity>` rather than a concrete `Vec` so a
/// caller assembling those scattered borrows can pass the chain straight
/// through; the *internal* representation is still `Vec<&mut Entity>` (the
/// body needs multiple passes over `entities`, which a bare `IntoIterator`
/// only supports once), collected right at the top of the generated `RefVec`
/// body, shadowing the parameter.
///
/// Both variants share the exact same SQL-building logic below; only the
/// outer signature and how `entities` is iterated differ, via `iter_ref` /
/// `iter_mut_ref`. `Vec<&mut Entity>::iter_mut()` yields `&mut &mut Entity`
/// (one level of indirection too many — it breaks the generic
/// `Self::extract_events(entity)` call, which needs `Entity: EsEntity` to
/// unify against a concrete `&mut Entity`, not `&mut &mut Entity`), so the
/// `RefVec` adapters reborrow down to a single level with `.map(|e| &mut
/// **e)` / `.map(|e| &**e)`, making the entity-loop bodies below identical
/// text for both modes.
enum BatchMode {
    OwnedSlice,
    RefVec,
}

impl ToTokens for UpdateAllFn<'_> {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        tokens.append_all(self.build(BatchMode::OwnedSlice));
        tokens.append_all(self.build(BatchMode::RefVec));
    }
}

impl UpdateAllFn<'_> {
    fn build(&self, mode: BatchMode) -> TokenStream {
        let entity = self.entity;
        let constraint_violation = &self.constraint_violation;
        let table_name = self.table_name;
        let events_table_name = self.events_table_name;
        let write_error_ty = &self.write_error_ty;
        let (narrow_import, narrow_call) = if self.update_can_reject {
            (quote! {}, quote! {})
        } else {
            (
                quote! { use es_entity::errlanes::ResultExt as _; },
                quote! { .narrow_rejected() },
            )
        };

        let (fn_name, entities_param, entities_prelude, iter_ref, iter_mut_ref) = match mode {
            BatchMode::OwnedSlice => (
                quote::format_ident!("update_all_in_op"),
                quote! { entities: &mut [#entity] },
                None,
                quote! { entities.iter() },
                quote! { entities.iter_mut() },
            ),
            BatchMode::RefVec => (
                quote::format_ident!("update_all_mut_in_op"),
                quote! { entities: impl IntoIterator<Item = &mut #entity> },
                Some(quote! {
                    let mut entities: Vec<&mut #entity> = entities.into_iter().collect();
                }),
                quote! { entities.iter().map(|e| &**e) },
                quote! { entities.iter_mut().map(|e| &mut **e) },
            ),
        };

        // Every nested field is batched once across the *whole* `entities`
        // batch — not once per parent — so the whole nested phase is a
        // handful of calls (one per nested field), never a loop over
        // `entities`. `OwnedSlice` doesn't already hold `&mut` borrows, so it
        // gathers them into a temporary `Vec` first; `RefVec` already is
        // that `Vec` and is reused directly.
        let nested_phase = if self.nested_fn_names.is_empty() {
            None
        } else {
            let nested_calls = self.nested_fn_names.iter().map(|f| match mode {
                BatchMode::OwnedSlice => quote! {
                    self.#f(op, &mut __nested_refs).await.map_err(es_entity::LiftNestedWrite::<#constraint_violation>::lift_nested)?;
                },
                BatchMode::RefVec => quote! {
                    self.#f(op, &mut entities).await.map_err(es_entity::LiftNestedWrite::<#constraint_violation>::lift_nested)?;
                },
            });
            let setup = matches!(mode, BatchMode::OwnedSlice).then(|| {
                quote! {
                    let mut __nested_refs: Vec<&mut #entity> = entities.iter_mut().collect();
                }
            });
            Some(quote! {
                #setup
                #(#nested_calls)*
            })
        };

        let id_type = self.id;

        let events_insert = EventsInsert::new(self.events_table_name, self.event_ctx);

        let payloads = self
            .forgettable_table_name
            .map(|table| ForgettablePayloads {
                table,
                id_type,
                event_type: self.event,
            });
        let forgettable_vars = payloads
            .as_ref()
            .map(|p| p.batch_declarations())
            .unwrap_or_default();
        let forgettable_extract = payloads
            .as_ref()
            .map(|p| p.gather_batch(quote! { entity.events() }, quote! { &entity.id }))
            .unwrap_or_default();
        let forgettable_insert = payloads
            .as_ref()
            .map(|p| p.insert_batch(self.events_table_name))
            .unwrap_or_default();

        let snapshot_upsert = self
            .snapshot_table_name
            .map(|table| SnapshotUpsert { table });

        // Every entity in the batch is only borrowed here, so the index columns
        // and the event arrays can be gathered in the same pass and written by
        // a single statement; the events insert joins the `updated` CTE, which
        // orders the index write first and detects rows that vanished.
        //
        // A repo with nested fields also writes the index row of an entity
        // whose descendants changed (so columns derived from children stay
        // current), and a root always does, since the row carries the
        // aggregate version. `pending_nested` records which entities that is
        // true for, before the nested phase drains the evidence.
        let is_root = self.is_root;
        let nested_repo = !self.nested_fn_names.is_empty();
        let combined = self.columns.updates_needed() || is_root;
        let tracks_pending = nested_repo && combined;
        let (vec_declarations, per_entity_pushes, persist_tokens, compact_tokens) = if combined {
            let (vecs, pushes, bind_tokens) = self
                .columns
                .update_all_arg_parts(syn::parse_quote! { entity });
            let set_clause = self.columns.sql_bulk_update_set();
            let column_names = self.columns.update_all_column_names();
            let n_columns = column_names.len();
            let placeholders = (1..=n_columns)
                .map(|i| format!("${i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let column_list = column_names.join(", ");
            let table_name = self.table_name;

            // A root's loaded versions are one more array, right after the
            // columns and ahead of `now`.
            let version_p = n_columns + 1;
            let now_p = n_columns + 1 + usize::from(is_root);
            let source = EventSource::BatchCte { cte: "updated" };
            let n_event_args = events_insert.arg_exprs(&source).len();

            let (snap_cte, snap_binds, compact_tokens) = match &snapshot_upsert {
                Some(su) => {
                    let ids_p = now_p + n_event_args;
                    let seqs_p = ids_p + 1;
                    let snaps_p = seqs_p + 1;
                    let firsts_p = snaps_p + 1;
                    let fp_p = firsts_p + 1;
                    let cte = format!(
                        ", {}",
                        su.cte_batch(ids_p, seqs_p, snaps_p, firsts_p, fp_p, now_p)
                    );
                    let binds = quote! {
                        .bind(&__snap_ids)
                        .bind(&__snap_seqs)
                        .bind(&__snap_jsons)
                        .bind(&__snap_firsts)
                        .bind(<<#entity as es_entity::EsEntity>::Snapshot as es_entity::EsSnapshot>::FINGERPRINT)
                    };
                    // With nested fields `recorded_at` is optional (a batch
                    // of descendant-only changes has no event rows), but only
                    // entities with events are ever compacted.
                    let recorded_at_expr = if nested_repo {
                        quote! { recorded_at.expect("a write with events has a recorded_at") }
                    } else {
                        quote! { recorded_at }
                    };
                    let compact = su.compact_batch(quote! { #iter_mut_ref }, recorded_at_expr);
                    (cte, binds, compact)
                }
                None => (String::new(), quote! {}, quote! {}),
            };

            let event_binds = events_insert
                .arg_exprs(&source)
                .into_iter()
                .map(|expr| quote! { .bind(#expr) });

            let persist_tokens = if is_root {
                // The event insert rides in its own CTE so the closing
                // one-row SELECT reports how many index rows matched their
                // loaded version, whether or not any entity has events.
                let query = format!(
                    "WITH updated AS (UPDATE {table_name} SET version = {table_name}.version + 1{set_sep}{set_clause} \
                         FROM UNNEST({placeholders}, ${version_p}::INT[]) \
                         AS unnested({column_list}, version) \
                         WHERE {table_name}.id = unnested.id AND {table_name}.version = unnested.version \
                         RETURNING {table_name}.id){snap_cte}, \
                     inserted AS ({}) \
                     SELECT (SELECT COUNT(*) FROM updated) AS n_updated, \
                     (SELECT MAX(recorded_at) FROM inserted) AS recorded_at",
                    events_insert.sql(&source, now_p, now_p + 1),
                    set_sep = if set_clause.is_empty() { "" } else { ", " },
                );
                quote! {
                    #narrow_import
                    let __row = sqlx::query(#query)
                        #(#bind_tokens)*
                        .bind(&__versions)
                        #(#event_binds)*
                        #snap_binds
                        .fetch_one(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} batch conflict", #table_name)))
                        #narrow_call?;

                    // Every kept entity's row must have matched its loaded
                    // version: a short count is a lost race, and the whole
                    // call fails with it.
                    let n_updated: i64 = __row.try_get("n_updated")?;
                    if n_updated as usize != n_kept {
                        return Err(errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!(
                                    "{} version conflict: batch updated {} of {} rows",
                                    #table_name,
                                    n_updated,
                                    n_kept
                                ))
                                .into());
                    }

                    #forgettable_insert

                    let recorded_at: Option<es_entity::prelude::chrono::DateTime<es_entity::prelude::chrono::Utc>> = __row.try_get("recorded_at")?;
                    for (__idx, entity) in #iter_mut_ref.enumerate() {
                        let events = Self::extract_events(entity);
                        let __had_events = events.any_new();
                        if !__had_events && !__pending_nested[__idx] {
                            continue;
                        }
                        es_entity::AggregateVersion::root_row_written(events);
                        if __had_events {
                            events.mark_new_events_persisted_at(
                                recorded_at.ok_or(sqlx::Error::RowNotFound)?,
                            );
                        }
                    }
                }
            } else {
                let query = format!(
                    "WITH updated AS (UPDATE {table_name} SET {set_clause} \
                         FROM UNNEST({placeholders}) \
                         AS unnested({column_list}) \
                         WHERE {table_name}.id = unnested.id RETURNING {table_name}.id){snap_cte} {}",
                    events_insert.sql(&source, now_p, now_p + 1),
                );
                // A repo with nested fields rewrites the columns of entities
                // with descendant-only changes too; those have no event rows.
                let (recorded_at_tokens, mark_tokens) = if nested_repo {
                    (
                        quote! {
                            let recorded_at: Option<es_entity::prelude::chrono::DateTime<es_entity::prelude::chrono::Utc>> = match rows.first() {
                                Some(row) => Some(row.try_get("recorded_at")?),
                                None => None,
                            };
                        },
                        quote! {
                            events.mark_new_events_persisted_at(
                                recorded_at.ok_or(sqlx::Error::RowNotFound)?,
                            );
                        },
                    )
                } else {
                    (
                        quote! {
                            let recorded_at = rows
                                .first()
                                .ok_or(sqlx::Error::RowNotFound)
                                .and_then(|row| row.try_get("recorded_at"))?;
                        },
                        quote! { events.mark_new_events_persisted_at(recorded_at); },
                    )
                };
                quote! {
                    #narrow_import
                    let expected_events = all_ids.len();
                    let rows = sqlx::query(#query)
                        #(#bind_tokens)*
                        #(#event_binds)*
                        #snap_binds
                        .fetch_all(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} batch conflict", #table_name)))
                        #narrow_call?;

                    #forgettable_insert

                    // Every event row joins an index row this same statement
                    // updated, so a short count means at least one row went
                    // missing — unlike `create_all`, these are pre-existing
                    // rows, so a concurrent delete of any one of them is a
                    // genuine race, not a torn batch.
                    if rows.len() != expected_events {
                        return Err(errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!(
                                    "{} batch wrote {} of {} events",
                                    #table_name,
                                    rows.len(),
                                    expected_events
                                ))
                                .into());
                    }

                    #recorded_at_tokens
                    for entity in #iter_mut_ref {
                        let events = Self::extract_events(entity);
                        if events.any_new() {
                            #mark_tokens
                        }
                    }
                }
            };

            (Some(vecs), Some(pushes), persist_tokens, compact_tokens)
        } else {
            (
                None,
                None,
                quote! {
                    let mut all_event_refs: Vec<_> = #iter_mut_ref
                        .filter_map(|entity| {
                            let events = Self::extract_events(entity);
                            if events.any_new() { Some(events) } else { None }
                        })
                        .collect();
                    let n_persisted = Self::classify_conflict(
                        self.persist_events_batch(op, &mut all_event_refs).await,
                        #events_table_name,
                        || format!("{} batch conflict", #table_name),
                    )?;
                    drop(all_event_refs);
                },
                quote! {},
            )
        };

        // Gathering of the event arrays only happens for the combined path;
        // the no-index-column path defers entirely to `persist_events_batch`.
        let (event_collection_vars, event_collection_pushes) = if combined {
            let batch_declarations = events_insert.batch_declarations(id_type);
            let gather =
                events_insert.gather_batch(quote! { entity.events() }, quote! { &entity.id });

            let (snap_declarations, snap_gather) = match &snapshot_upsert {
                Some(su) => {
                    let declarations = su.batch_declarations(id_type);
                    let gather = su.gather_batch(
                        quote! { <#entity as es_entity::HeadSnapshot>::capture(entity) },
                        quote! { entity.events() },
                        quote! { &entity.id },
                    );
                    (
                        quote! {
                            #declarations
                            let mut __snapshots_to_compact: std::collections::HashMap<#id_type, (<#entity as es_entity::EsEntity>::Snapshot, Option<es_entity::prelude::chrono::DateTime<es_entity::prelude::chrono::Utc>>)> = std::collections::HashMap::new();
                        },
                        gather,
                    )
                }
                None => (quote! {}, quote! {}),
            };
            // An entity kept only for descendant changes has no events, and
            // a snapshot is a cache of the stream, not part of the aggregate
            // write: it must not be (re)written for it.
            let snap_gather = if nested_repo && !snap_gather.is_empty() {
                quote! { if entity.events().any_new() { #snap_gather } }
            } else {
                snap_gather
            };

            (
                quote! {
                    #batch_declarations
                    let mut n_persisted: std::collections::HashMap<#id_type, usize> = std::collections::HashMap::new();
                    #forgettable_vars
                    #snap_declarations
                },
                quote! {
                    #gather
                    #forgettable_extract
                    n_persisted.insert(entity.id.clone(), n_new);
                    #snap_gather
                },
            )
        } else {
            (quote! {}, quote! {})
        };

        #[cfg(feature = "instrument")]
        let (instrument_attr, error_recording, count_recording) = {
            let entity_name = entity.to_string();
            let repo_name = &self.repo_name_snake;
            let span_suffix = match mode {
                BatchMode::OwnedSlice => "update_all",
                BatchMode::RefVec => "update_all_mut",
            };
            let span_name = format!("{}.{}", repo_name, span_suffix);
            let count_field = match mode {
                BatchMode::OwnedSlice => quote! { count = entities.len(), },
                BatchMode::RefVec => quote! { count = tracing::field::Empty, },
            };
            let count_recording = matches!(mode, BatchMode::RefVec).then(|| {
                quote! {
                    tracing::Span::current().record("count", entities.len());
                }
            });
            (
                quote! {
                    #[tracing::instrument(name = #span_name, skip_all, fields(entity = #entity_name, #count_field error = tracing::field::Empty, exception.message = tracing::field::Empty, exception.type = tracing::field::Empty))]
                },
                quote! {
                    if let Err(ref e) = __result {
                        tracing::Span::current().record("error", true);
                        tracing::Span::current().record("exception.message", tracing::field::display(e));
                        tracing::Span::current().record("exception.type", std::any::type_name_of_val(e));
                    }
                },
                count_recording,
            )
        };
        #[cfg(not(feature = "instrument"))]
        let (instrument_attr, error_recording, count_recording) =
            (quote! {}, quote! {}, None::<TokenStream>);

        let post_persist_check = if self.post_persist_hook {
            quote! {
                self.execute_post_persist_hook(op, &entity, entity.events().last_persisted(n_events)).await?;
            }
        } else {
            quote! {}
        };

        // Which entities the batch statement covers: those with new events,
        // and (for a repo that rewrites columns of descendant-only changes)
        // those whose descendants changed. The pending-work answer is taken
        // before the nested phase, which drains the evidence.
        let (pending_decl, version_decl) = if tracks_pending {
            (
                quote! {
                    let __pending_nested: Vec<bool> = #iter_ref
                        .map(|entity| es_entity::EsEntity::__has_pending_nested(entity))
                        .collect();
                },
                if is_root {
                    quote! { let mut __versions: Vec<i32> = Vec::new(); }
                } else {
                    quote! {}
                },
            )
        } else {
            (quote! {}, quote! {})
        };

        // A clean entity whose loaded state had no matching snapshot (a
        // fingerprint change, or one that predates `snapshot` altogether)
        // gets one chance per call to refresh here — dirty entities either
        // already snapshotted inline above, or their `capture()` still says
        // `None`, in which case this is a cheap no-op.
        let stale_refresh_loop = self.snapshot_table_name.map(|_| {
            quote! {
                for entity in #iter_mut_ref {
                    if !entity.events().any_new() && entity.events().snapshot().is_none() {
                        self.__persist_snapshot_in_op(op, entity).await?;
                    }
                }
            }
        });

        let gather_loop = if tracks_pending {
            let version_push = if is_root {
                quote! {
                    __versions.push(es_entity::AggregateVersion::loaded(entity.events())?);
                }
            } else {
                quote! {}
            };
            quote! {
                let mut n_kept = 0usize;
                for (__idx, entity) in #iter_ref.enumerate() {
                    if !entity.events().any_new() && !__pending_nested[__idx] {
                        continue;
                    }
                    n_kept += 1;

                    #per_entity_pushes
                    #version_push
                    #event_collection_pushes
                }

                if n_kept == 0 {
                    #stale_refresh_loop
                    return Ok(0);
                }
            }
        } else {
            quote! {
                let mut has_new_events = false;
                for entity in #iter_ref {
                    if !entity.events().any_new() {
                        continue;
                    }
                    has_new_events = true;

                    #per_entity_pushes
                    #event_collection_pushes
                }

                if !has_new_events {
                    #stale_refresh_loop
                    return Ok(0);
                }
            }
        };

        let standalone_wrapper =
            (matches!(mode, BatchMode::OwnedSlice) && !self.in_op_only).then(|| {
                quote! {
                    pub async fn update_all(
                        &self,
                        entities: &mut [#entity]
                    ) -> Result<usize, #write_error_ty> {
                        let mut op = self.begin_op().await?;
                        let res = self.update_all_in_op(&mut op, entities).await?;
                        op.commit().await?;
                        Ok(res)
                    }
                }
            });

        quote! {
            #standalone_wrapper

            #instrument_attr
            pub async fn #fn_name<OP>(
                &self,
                op: &mut OP,
                #entities_param
            ) -> Result<usize, #write_error_ty>
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<usize, #write_error_ty> = async {
                    use es_entity::prelude::sqlx::Row;

                    #entities_prelude
                    #count_recording

                    if entities.is_empty() {
                        return Ok(0);
                    }

                    #pending_decl
                    #nested_phase

                    #vec_declarations
                    #event_collection_vars
                    #version_decl

                    #gather_loop

                    #persist_tokens

                    let mut total_events = 0usize;
                    for entity in #iter_mut_ref {
                        if let Some(&n_events) = n_persisted.get(&entity.id) {
                            if n_events > 0 {
                                #post_persist_check
                                total_events += n_events;
                            }
                        }
                    }

                    #compact_tokens

                    #stale_refresh_loop

                    Ok(total_events)
                }.await;

                #error_recording
                __result
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proc_macro2::Span;
    use syn::Ident;

    #[test]
    fn update_all_fn() {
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
        let update_all_fn = UpdateAllFn {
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
        update_all_fn.to_tokens(&mut tokens);

        let write_error_ty = quote! { es_entity::RepoWriteError<EntityConstraintViolation> };
        let expected = quote! {
            pub async fn update_all(
                &self,
                entities: &mut [Entity]
            ) -> Result<usize, #write_error_ty> {
                let mut op = self.begin_op().await?;
                let res = self.update_all_in_op(&mut op, entities).await?;
                op.commit().await?;
                Ok(res)
            }

            pub async fn update_all_in_op<OP>(
                &self,
                op: &mut OP,
                entities: &mut [Entity]
            ) -> Result<usize, #write_error_ty>
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<usize, #write_error_ty> = async {
                    use es_entity::prelude::sqlx::Row;

                    if entities.is_empty() {
                        return Ok(0);
                    }

                    let mut id_collection = Vec::new();
                    let mut name_collection = Vec::new();

                    let mut all_ids: Vec<&EntityId> = Vec::new();
                    let mut all_sequences: Vec<i32> = Vec::new();
                    let mut all_types = Vec::new();
                    let mut all_serialized = Vec::new();
                    let mut n_persisted: std::collections::HashMap<EntityId, usize> = std::collections::HashMap::new();

                    let mut has_new_events = false;
                    for entity in entities.iter() {
                        if !entity.events().any_new() {
                            continue;
                        }
                        has_new_events = true;

                        let id = &entity.id;
                        let name = &entity.name;
                        id_collection.push(id);
                        name_collection.push(name);
                        let offset = entity.events().len_persisted() + 1;
                        let types = entity.events().new_event_types();
                        let serialized = entity.events().serialize_new_events();

                        let n_new = serialized.len();
                        all_types.extend(types);
                        all_serialized.extend(serialized);
                        all_ids.extend(std::iter::repeat(&entity.id).take(n_new));
                        all_sequences.extend((offset..).take(n_new).map(|i| i as i32));
                        n_persisted.insert(entity.id.clone(), n_new);
                    }

                    if !has_new_events {
                        return Ok(0);
                    }

                    let expected_events = all_ids.len();
                    let rows = sqlx::query("WITH updated AS (UPDATE entities SET name = unnested.name FROM UNNEST($1, $2) AS unnested(id, name) WHERE entities.id = unnested.id RETURNING entities.id) INSERT INTO entity_events (id, recorded_at, sequence, event_type, event) SELECT unnested.id, COALESCE($3, NOW()), unnested.sequence, unnested.event_type, unnested.event FROM UNNEST($4, $5::INT[], $6::TEXT[], $7::JSONB[]) AS unnested(id, sequence, event_type, event) JOIN updated ON updated.id = unnested.id RETURNING recorded_at")
                        .bind(id_collection)
                        .bind(name_collection)
                        .bind(op.maybe_now())
                        .bind(&all_ids)
                        .bind(&all_sequences)
                        .bind(&all_types)
                        .bind(&all_serialized)
                        .fetch_all(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} batch conflict", "entities")))?;

                    if rows.len() != expected_events {
                        return Err(errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!(
                                    "{} batch wrote {} of {} events",
                                    "entities",
                                    rows.len(),
                                    expected_events
                                ))
                                .into());
                    }

                    let recorded_at = rows
                        .first()
                        .ok_or(sqlx::Error::RowNotFound)
                        .and_then(|row| row.try_get("recorded_at"))?;
                    for entity in entities.iter_mut() {
                        let events = Self::extract_events(entity);
                        if events.any_new() {
                            events.mark_new_events_persisted_at(recorded_at);
                        }
                    }

                    let mut total_events = 0usize;
                    for entity in entities.iter_mut() {
                        if let Some(&n_events) = n_persisted.get(&entity.id) {
                            if n_events > 0 {
                                total_events += n_events;
                            }
                        }
                    }

                    Ok(total_events)
                }.await;

                __result
            }

            pub async fn update_all_mut_in_op<OP>(
                &self,
                op: &mut OP,
                entities: impl IntoIterator<Item = &mut Entity>
            ) -> Result<usize, #write_error_ty>
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<usize, #write_error_ty> = async {
                    use es_entity::prelude::sqlx::Row;

                    let mut entities: Vec<&mut Entity> = entities.into_iter().collect();

                    if entities.is_empty() {
                        return Ok(0);
                    }

                    let mut id_collection = Vec::new();
                    let mut name_collection = Vec::new();

                    let mut all_ids: Vec<&EntityId> = Vec::new();
                    let mut all_sequences: Vec<i32> = Vec::new();
                    let mut all_types = Vec::new();
                    let mut all_serialized = Vec::new();
                    let mut n_persisted: std::collections::HashMap<EntityId, usize> = std::collections::HashMap::new();

                    let mut has_new_events = false;
                    for entity in entities.iter().map(|e| &**e) {
                        if !entity.events().any_new() {
                            continue;
                        }
                        has_new_events = true;

                        let id = &entity.id;
                        let name = &entity.name;
                        id_collection.push(id);
                        name_collection.push(name);
                        let offset = entity.events().len_persisted() + 1;
                        let types = entity.events().new_event_types();
                        let serialized = entity.events().serialize_new_events();

                        let n_new = serialized.len();
                        all_types.extend(types);
                        all_serialized.extend(serialized);
                        all_ids.extend(std::iter::repeat(&entity.id).take(n_new));
                        all_sequences.extend((offset..).take(n_new).map(|i| i as i32));
                        n_persisted.insert(entity.id.clone(), n_new);
                    }

                    if !has_new_events {
                        return Ok(0);
                    }

                    let expected_events = all_ids.len();
                    let rows = sqlx::query("WITH updated AS (UPDATE entities SET name = unnested.name FROM UNNEST($1, $2) AS unnested(id, name) WHERE entities.id = unnested.id RETURNING entities.id) INSERT INTO entity_events (id, recorded_at, sequence, event_type, event) SELECT unnested.id, COALESCE($3, NOW()), unnested.sequence, unnested.event_type, unnested.event FROM UNNEST($4, $5::INT[], $6::TEXT[], $7::JSONB[]) AS unnested(id, sequence, event_type, event) JOIN updated ON updated.id = unnested.id RETURNING recorded_at")
                        .bind(id_collection)
                        .bind(name_collection)
                        .bind(op.maybe_now())
                        .bind(&all_ids)
                        .bind(&all_sequences)
                        .bind(&all_types)
                        .bind(&all_serialized)
                        .fetch_all(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} batch conflict", "entities")))?;

                    if rows.len() != expected_events {
                        return Err(errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!(
                                    "{} batch wrote {} of {} events",
                                    "entities",
                                    rows.len(),
                                    expected_events
                                ))
                                .into());
                    }

                    let recorded_at = rows
                        .first()
                        .ok_or(sqlx::Error::RowNotFound)
                        .and_then(|row| row.try_get("recorded_at"))?;
                    for entity in entities.iter_mut().map(|e| &mut **e) {
                        let events = Self::extract_events(entity);
                        if events.any_new() {
                            events.mark_new_events_persisted_at(recorded_at);
                        }
                    }

                    let mut total_events = 0usize;
                    for entity in entities.iter_mut().map(|e| &mut **e) {
                        if let Some(&n_events) = n_persisted.get(&entity.id) {
                            if n_events > 0 {
                                total_events += n_events;
                            }
                        }
                    }

                    Ok(total_events)
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    #[test]
    fn update_all_fn_no_columns() {
        let id = syn::parse_str("EntityId").unwrap();
        let entity = Ident::new("Entity", Span::call_site());

        let mut columns = Columns::default();
        columns.set_id_column(&id);

        let event = Ident::new("EntityEvent", Span::call_site());
        let update_all_fn = UpdateAllFn {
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
        update_all_fn.to_tokens(&mut tokens);

        let write_error_ty = quote! { es_entity::RepoWriteError<EntityConstraintViolation> };
        let expected = quote! {
            pub async fn update_all(
                &self,
                entities: &mut [Entity]
            ) -> Result<usize, #write_error_ty> {
                let mut op = self.begin_op().await?;
                let res = self.update_all_in_op(&mut op, entities).await?;
                op.commit().await?;
                Ok(res)
            }

            pub async fn update_all_in_op<OP>(
                &self,
                op: &mut OP,
                entities: &mut [Entity]
            ) -> Result<usize, #write_error_ty>
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<usize, #write_error_ty> = async {
                    use es_entity::prelude::sqlx::Row;

                    if entities.is_empty() {
                        return Ok(0);
                    }

                    let mut has_new_events = false;
                    for entity in entities.iter() {
                        if !entity.events().any_new() {
                            continue;
                        }
                        has_new_events = true;
                    }

                    if !has_new_events {
                        return Ok(0);
                    }

                    let mut all_event_refs: Vec<_> = entities.iter_mut()
                        .filter_map(|entity| {
                            let events = Self::extract_events(entity);
                            if events.any_new() { Some(events) } else { None }
                        })
                        .collect();
                    let n_persisted = Self::classify_conflict(
                        self.persist_events_batch(op, &mut all_event_refs).await,
                        "entity_events",
                        || format!("{} batch conflict", "entities"),
                    )?;
                    drop(all_event_refs);

                    let mut total_events = 0usize;
                    for entity in entities.iter_mut() {
                        if let Some(&n_events) = n_persisted.get(&entity.id) {
                            if n_events > 0 {
                                total_events += n_events;
                            }
                        }
                    }

                    Ok(total_events)
                }.await;

                __result
            }

            pub async fn update_all_mut_in_op<OP>(
                &self,
                op: &mut OP,
                entities: impl IntoIterator<Item = &mut Entity>
            ) -> Result<usize, #write_error_ty>
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<usize, #write_error_ty> = async {
                    use es_entity::prelude::sqlx::Row;

                    let mut entities: Vec<&mut Entity> = entities.into_iter().collect();

                    if entities.is_empty() {
                        return Ok(0);
                    }

                    let mut has_new_events = false;
                    for entity in entities.iter().map(|e| &**e) {
                        if !entity.events().any_new() {
                            continue;
                        }
                        has_new_events = true;
                    }

                    if !has_new_events {
                        return Ok(0);
                    }

                    let mut all_event_refs: Vec<_> = entities.iter_mut().map(|e| &mut **e)
                        .filter_map(|entity| {
                            let events = Self::extract_events(entity);
                            if events.any_new() { Some(events) } else { None }
                        })
                        .collect();
                    let n_persisted = Self::classify_conflict(
                        self.persist_events_batch(op, &mut all_event_refs).await,
                        "entity_events",
                        || format!("{} batch conflict", "entities"),
                    )?;
                    drop(all_event_refs);

                    let mut total_events = 0usize;
                    for entity in entities.iter_mut().map(|e| &mut **e) {
                        if let Some(&n_events) = n_persisted.get(&entity.id) {
                            if n_events > 0 {
                                total_events += n_events;
                            }
                        }
                    }

                    Ok(total_events)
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
    fn update_all_fn_cannot_reject_returns_repo_fault() {
        let id = syn::parse_str("EntityId").unwrap();
        let entity = Ident::new("Entity", Span::call_site());

        let mut columns = Columns::default();
        columns.set_id_column(&id);

        let event = Ident::new("EntityEvent", Span::call_site());
        let update_all_fn = UpdateAllFn {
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
        update_all_fn.to_tokens(&mut tokens);
        let out = tokens.to_string();

        assert_eq!(
            out.matches("-> Result < usize , es_entity :: RepoFault >")
                .count(),
            3,
            "expected update_all / update_all_in_op / update_all_mut_in_op to all narrow to RepoFault, got: {out}"
        );
        assert!(
            !out.contains("RepoWriteError"),
            "RepoWriteError must not appear when update_can_reject is false: {out}"
        );
    }

    /// A snapshot repo's `update_all_in_op` refreshes clean-but-stale
    /// entities (no matching snapshot loaded) both when the whole batch has
    /// no staged events, and after persisting whichever entities did.
    #[test]
    fn update_all_fn_with_snapshot_refreshes_stale_clean_entities() {
        let id = syn::parse_str("EntityId").unwrap();
        let entity = Ident::new("Entity", Span::call_site());
        let mut columns = Columns::default();
        columns.set_id_column(&id);

        let event = Ident::new("EntityEvent", Span::call_site());
        let update_all_fn = UpdateAllFn {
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
        update_all_fn.to_tokens(&mut tokens);
        let out = tokens.to_string();

        // Emitted twice per generated fn (early-return path, persisted
        // path) and once each for `update_all_in_op` / `update_all_mut_in_op`.
        assert_eq!(
            out.matches("self . __persist_snapshot_in_op (op , entity)")
                .count(),
            4,
            "expected the refresh call on both paths, in both generated fns: {out}"
        );
        assert_eq!(
            out.matches(". snapshot () . is_none ()").count(),
            4,
            "expected the staleness check on both paths, in both generated fns: {out}"
        );
    }
}

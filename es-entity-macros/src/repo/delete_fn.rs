use darling::ToTokens;
use proc_macro2::TokenStream;
use quote::{TokenStreamExt, quote};

use super::{
    events_write::{EventSource, EventsInsert, ForgettablePayloads},
    options::*,
};

pub struct DeleteFn<'a> {
    in_op_only: bool,
    id: &'a syn::Ident,
    event: &'a syn::Ident,
    entity: &'a syn::Ident,
    table_name: &'a str,
    events_table_name: &'a str,
    event_ctx: bool,
    columns: &'a Columns,
    delete_option: &'a DeleteOption,
    nested_delete_fn_names: Vec<syn::Ident>,
    /// The root of a nested aggregate: the delete checks and bumps the
    /// aggregate `version`.
    is_root: bool,
    post_persist_hook: bool,
    forgettable_table_name: Option<&'a str>,
    /// `RepositoryOptions::update_can_reject`: `false` narrows the generated
    /// signatures from `RepoWriteError<CV>` to `es_entity::RepoFault`.
    can_reject: bool,
    /// The generated signatures' error type, see
    /// `RepositoryOptions::update_error_ty`.
    write_error_ty: TokenStream,
    #[cfg(feature = "instrument")]
    repo_name_snake: String,
}

impl<'a> DeleteFn<'a> {
    pub fn from(opts: &'a RepositoryOptions) -> Self {
        Self {
            in_op_only: opts.in_op_only(),
            id: opts.id(),
            event: opts.event(),
            entity: opts.entity(),
            columns: &opts.columns,
            table_name: opts.table_name(),
            events_table_name: opts.events_table_name(),
            event_ctx: opts.event_context_enabled(),
            delete_option: &opts.delete,
            nested_delete_fn_names: opts
                .all_nested()
                .map(|f| f.delete_nested_fn_name())
                .collect(),
            is_root: opts.is_root(),
            post_persist_hook: opts.post_persist_hook.is_some(),
            forgettable_table_name: opts.forgettable_table_name(),
            can_reject: opts.update_can_reject(),
            write_error_ty: opts.update_error_ty(),
            #[cfg(feature = "instrument")]
            repo_name_snake: opts.repo_name_snake_case(),
        }
    }
}

impl ToTokens for DeleteFn<'_> {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        if !self.delete_option.is_soft() {
            return;
        }

        let entity = self.entity;
        let table_name = self.table_name;

        let nested_deletes = self.nested_delete_fn_names.iter().map(|f| {
            quote! {
                Self::#f(op, &entity).await?;
            }
        });

        // Soft-delete auto-forgets: forgettable index columns are set to NULL
        // (not re-persisted from the live entity), matching `forget()`.
        let assignments = self
            .columns
            .variable_assignments_for_delete(syn::parse_quote! { entity });
        let constraint_values = self.columns.delete_constraint_values(entity);
        let column_updates = self.columns.sql_updates_for_delete();
        let args = self.columns.update_query_args_for_delete();

        // The soft-delete flag and the entity's staged events go out as one
        // statement; the events insert reads from the CTE so the index write
        // is ordered first. `delete` may have no staged events at all, in
        // which case the UNNEST is empty and only the CTE does work.
        let events_insert = EventsInsert::new(self.events_table_name, self.event_ctx);
        let is_root = self.is_root;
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
        let query = if is_root {
            // A root's delete checks and bumps the aggregate version in the
            // same statement; the closing one-row SELECT reports whether the
            // row matched (a stale version or a vanished row is a lost race).
            format!(
                "WITH updated AS (UPDATE {} SET version = version + 1, {}{}deleted = TRUE WHERE id = $1 AND version = ${} RETURNING id), \
                 inserted AS ({}) \
                 SELECT (SELECT COUNT(*) FROM updated) AS \"n_updated!\", \
                 (SELECT MAX(recorded_at) FROM inserted) AS recorded_at",
                self.table_name,
                column_updates,
                if column_updates.is_empty() { "" } else { ", " },
                version_p,
                events_insert.sql(&source, now_p, now_p + 2),
            )
        } else {
            format!(
                "WITH updated AS (UPDATE {} SET {}{}deleted = TRUE WHERE id = $1 RETURNING id) {}",
                self.table_name,
                column_updates,
                if column_updates.is_empty() { "" } else { ", " },
                events_insert.sql(&source, now_p, now_p + 2),
            )
        };

        let gather = events_insert.gather_per_entity(quote! { entity.events() });
        let event_args = events_insert.arg_exprs(&source);

        #[cfg(feature = "instrument")]
        let (instrument_attr, record_id, error_recording) = {
            let entity_name = entity.to_string();
            let repo_name = &self.repo_name_snake;
            let span_name = format!("{}.delete", repo_name);
            (
                quote! {
                    #[tracing::instrument(name = #span_name, skip_all, fields(entity = #entity_name, id = tracing::field::Empty, error = tracing::field::Empty, exception.message = tracing::field::Empty, exception.type = tracing::field::Empty))]
                },
                quote! {
                    tracing::Span::current().record("id", tracing::field::debug(&entity.id));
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

        let post_persist_check = if self.post_persist_hook {
            quote! {
                self.execute_post_persist_hook(op, &entity, entity.events().last_persisted(n_events)).await?;
            }
        } else {
            quote! {}
        };

        let id_type = self.id;
        let event_type = self.event;
        // The payload purge runs *before* the combined statement: staged
        // events are persisted after it, so — as before — a payload staged but
        // not yet persisted at delete time survives the delete.
        let forget_payloads = if let Some(forgettable_tbl) = self.forgettable_table_name {
            let forget_query = format!("DELETE FROM {} WHERE entity_id = $1", forgettable_tbl);
            quote! {
                sqlx::query!(
                    #forget_query,
                    id as &#id_type
                )
                .execute(op.as_executor())
                .await?;
            }
        } else {
            quote! {}
        };

        let staged_payload_insert = match self.forgettable_table_name {
            Some(table) => ForgettablePayloads {
                table,
                id_type,
                event_type,
            }
            .insert_per_entity(
                quote! { entity.events() },
                self.events_table_name,
                None,
            ),
            None => quote! {},
        };

        let write_error_ty = &self.write_error_ty;
        let (rejection_prelude, rejection_tail, constraint_values) = if self.can_reject {
            (
                quote! { use es_entity::errlanes::ResultExt as _; },
                quote! { .map_rejected(|r| r.with_attempted(__constraint_values))? },
                constraint_values,
            )
        } else {
            (
                quote! { use es_entity::errlanes::ResultExt as _; },
                quote! { .narrow_rejected()? },
                quote! {},
            )
        };

        let exec = if is_root {
            quote! {
                let __version = es_entity::AggregateVersion::loaded(entity.events())?;

                let new_events = entity.events().any_new();
                #gather

                let __row = sqlx::query!(
                    #query,
                    #(#args,)*
                    __version,
                    #(#event_args),*
                )
                    .fetch_one(op.as_executor())
                    .await
                    .map_err(|e| Self::classify_update_write(e, format!("{} seq conflict", #table_name)))
                    #rejection_tail;

                // No row updated: the version we loaded at is stale, or the
                // row is gone. Either way another writer got there first.
                if __row.n_updated == 0 {
                    return Err(errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                        .with_context(format!("{} version conflict", #table_name))
                        .into());
                }

                #staged_payload_insert

                if new_events {
                    let recorded_at = __row.recorded_at
                        .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                            .with_context(format!("{} row vanished", #table_name))
                        )?;
                    let n_events = Self::extract_events(&mut entity)
                        .mark_new_events_persisted_at(recorded_at);

                    #post_persist_check
                }
            }
        } else {
            quote! {
                let new_events = entity.events().any_new();
                #gather

                let rows = sqlx::query!(
                    #query,
                    #(#args,)*
                    #(#event_args),*
                )
                    .fetch_all(op.as_executor())
                    .await
                    .map_err(|e| Self::classify_update_write(e, format!("{} seq conflict", #table_name)))
                    #rejection_tail;

                #staged_payload_insert

                if new_events {
                    // No row means the CTE's UPDATE matched nothing — the
                    // entity was hard-deleted underneath us. That is a lost
                    // race, not an internal error.
                    let recorded_at = rows
                        .first()
                        .map(|row| row.recorded_at)
                        .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                            .with_context(format!("{} row vanished", #table_name))
                        )?;
                    let n_events = Self::extract_events(&mut entity)
                        .mark_new_events_persisted_at(recorded_at);

                    #post_persist_check
                }
            }
        };

        let standalone = (!self.in_op_only).then(|| {
            quote! {
                pub async fn delete(
                    &self,
                    entity: #entity
                ) -> Result<(), #write_error_ty> {
                    let mut op = self.begin_op().await?;
                    let res = self.delete_in_op(&mut op, entity).await?;
                    op.commit().await?;
                    Ok(res)
                }
            }
        });

        tokens.append_all(quote! {
            #standalone

            #instrument_attr
            pub async fn delete_in_op<OP>(&self,
                op: &mut OP,
                mut entity: #entity
            ) -> Result<(), #write_error_ty>
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<(), #write_error_ty> = async {
                    #rejection_prelude

                    #(#nested_deletes)*
                    #assignments
                    #constraint_values
                    #record_id

                    #forget_payloads

                    #exec

                    Ok(())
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
    fn delete_fn() {
        let id = Ident::new("EntityId", Span::call_site());
        let entity = Ident::new("Entity", Span::call_site());
        let mut columns = Columns::default();
        columns.set_id_column(&id);

        let event = Ident::new("EntityEvent", Span::call_site());
        let delete_fn = DeleteFn {
            in_op_only: false,
            id: &id,
            event: &event,
            entity: &entity,
            table_name: "entities",
            events_table_name: "entity_events",
            event_ctx: false,
            columns: &columns,
            delete_option: &DeleteOption::Soft,
            nested_delete_fn_names: Vec::new(),
            is_root: false,
            post_persist_hook: false,
            can_reject: true,
            write_error_ty: quote! { es_entity::RepoWriteError<EntityConstraintViolation> },
            forgettable_table_name: None,
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        delete_fn.to_tokens(&mut tokens);

        let expected = quote! {
            pub async fn delete(
                &self,
                entity: Entity
            ) -> Result<(), es_entity::RepoWriteError<EntityConstraintViolation> > {
                let mut op = self.begin_op().await?;
                let res = self.delete_in_op(&mut op, entity).await?;
                op.commit().await?;
                Ok(res)
            }

            pub async fn delete_in_op<OP>(
                &self,
                op: &mut OP,
                mut entity: Entity
            ) -> Result<(), es_entity::RepoWriteError<EntityConstraintViolation> >
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<(), es_entity::RepoWriteError<EntityConstraintViolation> > = async {
                    use es_entity::errlanes::ResultExt as _;

                    let id = &entity.id;
                    let __constraint_values = EntityConstraintValues { id: Some((*id).clone()), };

                    let new_events = entity.events().any_new();
                    let offset = entity.events().len_persisted();
                    let events_types = entity.events().new_event_types();
                    let serialized_events = entity.events().serialize_new_events();

                    let rows = sqlx::query!(
                        "WITH updated AS (UPDATE entities SET deleted = TRUE WHERE id = $1 RETURNING id) INSERT INTO entity_events (id, recorded_at, sequence, event_type, event) SELECT updated.id, COALESCE($2, NOW()), ROW_NUMBER() OVER () + $3, unnested.event_type, unnested.event FROM updated CROSS JOIN UNNEST($4::TEXT[], $5::JSONB[]) AS unnested(event_type, event) RETURNING recorded_at",
                        id as &EntityId,
                        op.maybe_now(),
                        offset as i32,
                        &events_types,
                        serialized_events.as_slice() as &[es_entity::RawJson]
                    )
                        .fetch_all(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} seq conflict", "entities")))
                        .map_rejected(|r| r.with_attempted(__constraint_values))?;

                    if new_events {
                        let recorded_at = rows
                            .first()
                            .map(|row| row.recorded_at)
                            .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!("{} row vanished", "entities"))
                            )?;
                        let n_events = Self::extract_events(&mut entity)
                            .mark_new_events_persisted_at(recorded_at);
                    }

                    Ok(())
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    #[test]
    fn delete_fn_with_update_columns() {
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
        let delete_fn = DeleteFn {
            in_op_only: false,
            id: &id,
            event: &event,
            entity: &entity,
            table_name: "entities",
            events_table_name: "entity_events",
            event_ctx: false,
            columns: &columns,
            delete_option: &DeleteOption::Soft,
            nested_delete_fn_names: Vec::new(),
            is_root: false,
            post_persist_hook: false,
            can_reject: true,
            write_error_ty: quote! { es_entity::RepoWriteError<EntityConstraintViolation> },
            forgettable_table_name: None,
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        delete_fn.to_tokens(&mut tokens);

        let expected = quote! {
            pub async fn delete(
                &self,
                entity: Entity
            ) -> Result<(), es_entity::RepoWriteError<EntityConstraintViolation> > {
                let mut op = self.begin_op().await?;
                let res = self.delete_in_op(&mut op, entity).await?;
                op.commit().await?;
                Ok(res)
            }

            pub async fn delete_in_op<OP>(
                &self,
                op: &mut OP,
                mut entity: Entity
            ) -> Result<(), es_entity::RepoWriteError<EntityConstraintViolation> >
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<(), es_entity::RepoWriteError<EntityConstraintViolation> > = async {
                    use es_entity::errlanes::ResultExt as _;

                    let id = &entity.id;
                    let name = &entity.name;
                    let __constraint_values = EntityConstraintValues { id: Some((*id).clone()), name: Some((*name).clone()), };

                    let new_events = entity.events().any_new();
                    let offset = entity.events().len_persisted();
                    let events_types = entity.events().new_event_types();
                    let serialized_events = entity.events().serialize_new_events();

                    let rows = sqlx::query!(
                        "WITH updated AS (UPDATE entities SET name = $2, deleted = TRUE WHERE id = $1 RETURNING id) INSERT INTO entity_events (id, recorded_at, sequence, event_type, event) SELECT updated.id, COALESCE($3, NOW()), ROW_NUMBER() OVER () + $4, unnested.event_type, unnested.event FROM updated CROSS JOIN UNNEST($5::TEXT[], $6::JSONB[]) AS unnested(event_type, event) RETURNING recorded_at",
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

                    if new_events {
                        let recorded_at = rows
                            .first()
                            .map(|row| row.recorded_at)
                            .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!("{} row vanished", "entities"))
                            )?;
                        let n_events = Self::extract_events(&mut entity)
                            .mark_new_events_persisted_at(recorded_at);
                    }

                    Ok(())
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    #[test]
    fn delete_fn_with_forgettable() {
        let id = Ident::new("EntityId", Span::call_site());
        let entity = Ident::new("Entity", Span::call_site());
        let mut columns = Columns::default();
        columns.set_id_column(&id);

        let event = Ident::new("EntityEvent", Span::call_site());
        let delete_fn = DeleteFn {
            in_op_only: false,
            id: &id,
            event: &event,
            entity: &entity,
            table_name: "entities",
            events_table_name: "entity_events",
            event_ctx: false,
            columns: &columns,
            delete_option: &DeleteOption::Soft,
            nested_delete_fn_names: Vec::new(),
            is_root: false,
            post_persist_hook: false,
            can_reject: true,
            write_error_ty: quote! { es_entity::RepoWriteError<EntityConstraintViolation> },
            forgettable_table_name: Some("entities_forgettable_payloads"),
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        delete_fn.to_tokens(&mut tokens);

        let expected = quote! {
            pub async fn delete(
                &self,
                entity: Entity
            ) -> Result<(), es_entity::RepoWriteError<EntityConstraintViolation> > {
                let mut op = self.begin_op().await?;
                let res = self.delete_in_op(&mut op, entity).await?;
                op.commit().await?;
                Ok(res)
            }

            pub async fn delete_in_op<OP>(
                &self,
                op: &mut OP,
                mut entity: Entity
            ) -> Result<(), es_entity::RepoWriteError<EntityConstraintViolation> >
            where
                OP: es_entity::AtomicOperation + ?Sized
            {
                let __result: Result<(), es_entity::RepoWriteError<EntityConstraintViolation> > = async {
                    use es_entity::errlanes::ResultExt as _;

                    let id = &entity.id;
                    let __constraint_values = EntityConstraintValues { id: Some((*id).clone()), };

                    sqlx::query!(
                        "DELETE FROM entities_forgettable_payloads WHERE entity_id = $1",
                        id as &EntityId
                    )
                    .execute(op.as_executor())
                    .await?;

                    let new_events = entity.events().any_new();
                    let offset = entity.events().len_persisted();
                    let events_types = entity.events().new_event_types();
                    let serialized_events = entity.events().serialize_new_events();

                    let rows = sqlx::query!(
                        "WITH updated AS (UPDATE entities SET deleted = TRUE WHERE id = $1 RETURNING id) INSERT INTO entity_events (id, recorded_at, sequence, event_type, event) SELECT updated.id, COALESCE($2, NOW()), ROW_NUMBER() OVER () + $3, unnested.event_type, unnested.event FROM updated CROSS JOIN UNNEST($4::TEXT[], $5::JSONB[]) AS unnested(event_type, event) RETURNING recorded_at",
                        id as &EntityId,
                        op.maybe_now(),
                        offset as i32,
                        &events_types,
                        serialized_events.as_slice() as &[es_entity::RawJson]
                    )
                        .fetch_all(op.as_executor())
                        .await
                        .map_err(|e| Self::classify_update_write(e, format!("{} seq conflict", "entities")))
                        .map_rejected(|r| r.with_attempted(__constraint_values))?;

                    let mut payload_sequences: Vec<i32> = Vec::new();
                    let mut payload_values: Vec<es_entity::prelude::serde_json::Value> = Vec::new();
                    for (idx, event_with_ctx) in entity.events().iter_new_events().enumerate() {
                        if let Some(payload) = EntityEvent::extract_forgettable_payloads(&event_with_ctx.event) {
                            payload_sequences.push((offset + 1 + idx) as i32);
                            payload_values.push(payload);
                        }
                    }
                    if !payload_sequences.is_empty() {
                        Self::classify_conflict(
                            sqlx::query!(
                                "INSERT INTO entities_forgettable_payloads (entity_id, sequence, payload) SELECT $1, unnested.sequence, unnested.payload FROM UNNEST($2::INT[], $3::JSONB[]) AS unnested(sequence, payload)",
                                id as &EntityId,
                                &payload_sequences,
                                &payload_values,
                            )
                            .execute(op.as_executor())
                            .await,
                            "entity_events",
                            || "forgettable payload insert conflicted on its own primary key".to_string(),
                        )?;
                    }

                    if new_events {
                        let recorded_at = rows
                            .first()
                            .map(|row| row.recorded_at)
                            .ok_or_else(|| errlanes::Transient::new(errlanes::TransientKind::OptimisticConflict)
                                .with_context(format!("{} row vanished", "entities"))
                            )?;
                        let n_events = Self::extract_events(&mut entity)
                            .mark_new_events_persisted_at(recorded_at);
                    }

                    Ok(())
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }
}

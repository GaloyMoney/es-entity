mod input;

use convert_case::{Case, Casing};
use darling::ToTokens;
use proc_macro2::{Span, TokenStream};
use quote::{TokenStreamExt, quote};

pub use input::QueryInput;

pub fn expand(input: QueryInput) -> darling::Result<proc_macro2::TokenStream> {
    let query = EsQuery::from(input);
    Ok(quote!(#query))
}

pub struct EsQuery {
    input: QueryInput,
}

impl From<QueryInput> for EsQuery {
    fn from(input: QueryInput) -> Self {
        Self { input }
    }
}

impl ToTokens for EsQuery {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let singular = pluralizer::pluralize(
            &self
                .input
                .table_name()
                .expect("Could not identify table name"),
            1,
            false,
        );
        let entity = if let Some(entity_ty) = &self.input.entity {
            entity_ty.clone()
        } else {
            let singular_without_prefix = pluralizer::pluralize(
                &self
                    .input
                    .table_name_without_prefix()
                    .expect("Could not identify table name"),
                1,
                false,
            );
            syn::Ident::new(
                &singular_without_prefix.to_case(Case::UpperCamel),
                Span::call_site(),
            )
        };

        let entity_snake = entity.to_string().to_case(Case::Snake);
        let repo_types_mod =
            syn::Ident::new(&format!("{entity_snake}_repo_types"), Span::call_site());
        let order_by = self.input.order_by();

        let events_table = syn::Ident::new(&format!("{singular}_events"), Span::call_site());
        let args = &self.input.arg_exprs;
        let n_args = args.len();
        let context_arg = format!("${}", n_args + 1);
        let user_sql = &self.input.sql;
        let raw_order_cols = self.input.order_by_columns_raw();

        let (payload_column, forgettable_join) =
            if let Some(ref forgettable_tbl) = self.input.forgettable_tbl {
                (
                    "p.payload as \"forgettable_payload?\"".to_string(),
                    format!(
                        " LEFT JOIN {} p ON e.id = p.entity_id AND e.sequence = p.sequence",
                        forgettable_tbl
                    ),
                )
            } else {
                (
                    "NULL::jsonb as \"forgettable_payload?\"".to_string(),
                    String::new(),
                )
            };

        let default_fingerprint: syn::Expr = syn::parse_quote! {
            <<<Self as es_entity::EsRepo>::Entity as es_entity::EsEntity>::Snapshot as es_entity::EsSnapshot>::FINGERPRINT
        };
        let fingerprint_expr = self
            .input
            .snapshot_fingerprint
            .clone()
            .unwrap_or(default_fingerprint);

        // `entity_id!` forces the non-null assertion: `i.id` is a primary-key
        // join key so it is always non-null, but sqlx cannot infer that through
        // a `UNION ALL` CTE (the unified cursor queries) and would otherwise
        // decode it as `Option<Repo__Id>`, breaking `Repo__DbEvent`. The
        // override is a safe no-op for the non-union queries.
        let (query, decode_fn) = if let Some(ref snapshot_tbl) = self.input.snapshot_tbl {
            let fingerprint_arg = format!("${}", n_args + 2);
            let (snapshot_payload_column, snapshot_payload_join) = match self.input.forgettable_tbl
            {
                Some(ref forgettable_tbl) => (
                    "sp.payload as \"snapshot_forgettable_payload?\"".to_string(),
                    format!(
                        " LEFT JOIN {forgettable_tbl} sp ON sp.entity_id = i.id AND sp.sequence = 0"
                    ),
                ),
                None => (
                    "NULL::jsonb as \"snapshot_forgettable_payload?\"".to_string(),
                    String::new(),
                ),
            };
            let query = format!(
                "WITH entities AS ({}) SELECT i.id AS \"entity_id!: Repo__Id\", COALESCE(e.sequence, s.sequence) AS \"sequence!\", e.event AS \"event?: es_entity::RawJson\", CASE WHEN {} THEN e.context ELSE NULL::jsonb END AS \"context?: es_entity::ContextData\", e.recorded_at AS \"recorded_at?\", {}, CASE WHEN e.sequence IS NULL OR e.sequence = s.sequence + 1 THEN s.snapshot END AS \"snapshot?: es_entity::RawJson\", s.sequence AS \"snapshot_sequence?\", s.recorded_at AS \"snapshot_recorded_at?\", s.first_recorded_at AS \"snapshot_first_recorded_at?\", {} FROM entities i LEFT JOIN {} s ON s.id = i.id AND s.fingerprint = {} LEFT JOIN {} e ON e.id = i.id AND e.sequence > COALESCE(s.sequence, 0){}{} ORDER BY {} COALESCE(e.sequence, s.sequence)",
                self.input.sql,
                context_arg,
                payload_column,
                snapshot_payload_column,
                snapshot_tbl,
                fingerprint_arg,
                events_table,
                forgettable_join,
                snapshot_payload_join,
                order_by,
            );
            (
                query,
                quote! { es_entity::decode_tagged_snapshot_row::<Repo__Id> },
            )
        } else {
            let query = format!(
                "WITH entities AS ({}) SELECT i.id AS \"entity_id!: Repo__Id\", e.sequence, e.event AS \"event: es_entity::RawJson\", CASE WHEN {} THEN e.context ELSE NULL::jsonb END as \"context: es_entity::ContextData\", e.recorded_at, {} FROM entities i JOIN {} e ON i.id = e.id{} ORDER BY {} e.sequence",
                self.input.sql,
                context_arg,
                payload_column,
                events_table,
                forgettable_join,
                order_by
            );
            (query, quote! { es_entity::decode_tagged_row::<Repo__Id> })
        };

        let fingerprint_bind = if self.input.snapshot_tbl.is_some() {
            quote! { #fingerprint_expr, }
        } else {
            quote! {}
        };

        let forgettable_check = if self.input.forgettable_tbl.is_none() {
            quote! {
                const _: () = assert!(
                    !Repo__Event::HAS_FORGETTABLE_FIELDS,
                    "es_query! requires `forgettable_tbl` parameter when the event type has Forgettable<T> fields"
                );
            }
        } else {
            quote! {}
        };

        let tbl_prefix_check = if self.input.tbl_prefix.is_none() && self.input.entity.is_none() {
            quote! {
                const _: () = assert!(
                    !REPO__HAS_TBL_PREFIX,
                    "es_query! requires `tbl_prefix` parameter when the repo uses tbl_prefix"
                );
            }
        } else {
            quote! {}
        };

        let snapshot_tbl_check = if self.input.snapshot_tbl.is_none() {
            quote! {
                const _: () = assert!(
                    !REPO__HAS_SNAPSHOT,
                    "es_query! on a `snapshot` repo requires the `snapshot_tbl` parameter"
                );
            }
        } else {
            quote! {
                const _: () = assert!(
                    REPO__HAS_SNAPSHOT,
                    "es_query! `snapshot_tbl` parameter given but this repo does not enable `snapshot`"
                );
            }
        };

        tokens.append_all(quote! {
            {
                use #repo_types_mod::*;

                #forgettable_check
                #tbl_prefix_check
                #snapshot_tbl_check

                es_entity::EsQuery::<Self, <Self as es_entity::EsRepo>::EsQueryFlavor, _, _, Repo__DbEvent>::new(
                    sqlx::query_as!(
                        Repo__DbEvent,
                        #query,
                        #(#args,)*
                        <<<Self as es_entity::EsRepo>::Entity as EsEntity>::Event>::event_context(),
                        #fingerprint_bind
                    ),
                    es_entity::TreeQuerySource {
                        user_sql: #user_sql,
                        order_by_cols: &[#(#raw_order_cols),*],
                        n_user_args: #n_args,
                        decode: #decode_fn,
                        snapshot_fingerprint: #fingerprint_expr,
                    },
                )
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use syn::parse_quote;

    use super::*;

    #[test]
    fn query() {
        let input: QueryInput = parse_quote!(
            sql = "SELECT * FROM users WHERE id = $1",
            args = [id as UserId]
        );

        let query = EsQuery::from(input);
        let mut tokens = TokenStream::new();
        query.to_tokens(&mut tokens);

        let expected = quote! {
            {
                use user_repo_types::*;

                const _: () = assert!(
                    !Repo__Event::HAS_FORGETTABLE_FIELDS,
                    "es_query! requires `forgettable_tbl` parameter when the event type has Forgettable<T> fields"
                );
                const _: () = assert!(
                    !REPO__HAS_TBL_PREFIX,
                    "es_query! requires `tbl_prefix` parameter when the repo uses tbl_prefix"
                );
                const _: () = assert!(
                    !REPO__HAS_SNAPSHOT,
                    "es_query! on a `snapshot` repo requires the `snapshot_tbl` parameter"
                );

                es_entity::EsQuery::<Self, <Self as es_entity::EsRepo>::EsQueryFlavor, _, _, Repo__DbEvent>::new(
                    sqlx::query_as!(
                        Repo__DbEvent,
                        "WITH entities AS (SELECT * FROM users WHERE id = $1) SELECT i.id AS \"entity_id!: Repo__Id\", e.sequence, e.event AS \"event: es_entity::RawJson\", CASE WHEN $2 THEN e.context ELSE NULL::jsonb END as \"context: es_entity::ContextData\", e.recorded_at, NULL::jsonb as \"forgettable_payload?\" FROM entities i JOIN user_events e ON i.id = e.id ORDER BY i.id, e.sequence",
                        id as UserId,
                        <<<Self as es_entity::EsRepo>::Entity as EsEntity>::Event>::event_context(),
                    ),
                    es_entity::TreeQuerySource {
                        user_sql: "SELECT * FROM users WHERE id = $1",
                        order_by_cols: &[],
                        n_user_args: 1usize,
                        decode: es_entity::decode_tagged_row::<Repo__Id>,
                        snapshot_fingerprint: < < <Self as es_entity::EsRepo>::Entity as es_entity::EsEntity>::Snapshot as es_entity::EsSnapshot>::FINGERPRINT,
                    },
                )
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    #[test]
    fn query_with_entity_ty() {
        let input: QueryInput = parse_quote!(
            entity = MyCustomEntity,
            sql = "SELECT * FROM my_custom_table WHERE id = $1",
            args = [id as MyCustomEntityId]
        );

        let query = EsQuery::from(input);
        let mut tokens = TokenStream::new();
        query.to_tokens(&mut tokens);

        let expected = quote! {
            {
                use my_custom_entity_repo_types::*;

                const _: () = assert!(
                    !Repo__Event::HAS_FORGETTABLE_FIELDS,
                    "es_query! requires `forgettable_tbl` parameter when the event type has Forgettable<T> fields"
                );
                const _: () = assert!(
                    !REPO__HAS_SNAPSHOT,
                    "es_query! on a `snapshot` repo requires the `snapshot_tbl` parameter"
                );

                es_entity::EsQuery::<Self, <Self as es_entity::EsRepo>::EsQueryFlavor, _, _, Repo__DbEvent>::new(
                    sqlx::query_as!(
                        Repo__DbEvent,
                        "WITH entities AS (SELECT * FROM my_custom_table WHERE id = $1) SELECT i.id AS \"entity_id!: Repo__Id\", e.sequence, e.event AS \"event: es_entity::RawJson\", CASE WHEN $2 THEN e.context ELSE NULL::jsonb END as \"context: es_entity::ContextData\", e.recorded_at, NULL::jsonb as \"forgettable_payload?\" FROM entities i JOIN my_custom_table_events e ON i.id = e.id ORDER BY i.id, e.sequence",
                        id as MyCustomEntityId,
                        <<<Self as es_entity::EsRepo>::Entity as EsEntity>::Event>::event_context(),
                    ),
                    es_entity::TreeQuerySource {
                        user_sql: "SELECT * FROM my_custom_table WHERE id = $1",
                        order_by_cols: &[],
                        n_user_args: 1usize,
                        decode: es_entity::decode_tagged_row::<Repo__Id>,
                        snapshot_fingerprint: < < <Self as es_entity::EsRepo>::Entity as es_entity::EsEntity>::Snapshot as es_entity::EsSnapshot>::FINGERPRINT,
                    },
                )
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    #[test]
    fn query_with_order() {
        let input: QueryInput = parse_quote!(
            sql = "SELECT name, id FROM entities WHERE ((name, id) > ($3, $2)) OR $2 IS NULL ORDER BY name, id LIMIT $1",
            args = [
                (first + 1) as i64,
                id as Option<MyCustomEntityId>,
                name as Option<String>
            ]
        );

        let query = EsQuery::from(input);
        let mut tokens = TokenStream::new();
        query.to_tokens(&mut tokens);

        let expected = quote! {
            {
                use entity_repo_types::*;

                const _: () = assert!(
                    !Repo__Event::HAS_FORGETTABLE_FIELDS,
                    "es_query! requires `forgettable_tbl` parameter when the event type has Forgettable<T> fields"
                );
                const _: () = assert!(
                    !REPO__HAS_TBL_PREFIX,
                    "es_query! requires `tbl_prefix` parameter when the repo uses tbl_prefix"
                );
                const _: () = assert!(
                    !REPO__HAS_SNAPSHOT,
                    "es_query! on a `snapshot` repo requires the `snapshot_tbl` parameter"
                );

                es_entity::EsQuery::<Self, <Self as es_entity::EsRepo>::EsQueryFlavor, _, _, Repo__DbEvent>::new(
                    sqlx::query_as!(
                        Repo__DbEvent,
                        "WITH entities AS (SELECT name, id FROM entities WHERE ((name, id) > ($3, $2)) OR $2 IS NULL ORDER BY name, id LIMIT $1) SELECT i.id AS \"entity_id!: Repo__Id\", e.sequence, e.event AS \"event: es_entity::RawJson\", CASE WHEN $4 THEN e.context ELSE NULL::jsonb END as \"context: es_entity::ContextData\", e.recorded_at, NULL::jsonb as \"forgettable_payload?\" FROM entities i JOIN entity_events e ON i.id = e.id ORDER BY i.name, i.id, i.id, e.sequence",
                        (first + 1) as i64,
                        id as Option<MyCustomEntityId>,
                        name as Option<String>,
                        <<<Self as es_entity::EsRepo>::Entity as EsEntity>::Event>::event_context(),
                    ),
                    es_entity::TreeQuerySource {
                        user_sql: "SELECT name, id FROM entities WHERE ((name, id) > ($3, $2)) OR $2 IS NULL ORDER BY name, id LIMIT $1",
                        order_by_cols: &["name", "id"],
                        n_user_args: 3usize,
                        decode: es_entity::decode_tagged_row::<Repo__Id>,
                        snapshot_fingerprint: < < <Self as es_entity::EsRepo>::Entity as es_entity::EsEntity>::Snapshot as es_entity::EsSnapshot>::FINGERPRINT,
                    },
                )
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    #[test]
    fn query_with_key_any_and_directional_order_groups_rows_per_key() {
        let input: QueryInput = parse_quote!(
            sql = "SELECT account_holder_id, created_at, id FROM entities WHERE account_holder_id = ANY($1) ORDER BY account_holder_id, created_at DESC, id DESC",
            args = [account_holder_ids as &[MyCustomEntityId]]
        );

        let query = EsQuery::from(input);
        let mut tokens = TokenStream::new();
        query.to_tokens(&mut tokens);
        let tokens = tokens.to_string();

        assert!(tokens.contains(
            "WITH entities AS (SELECT account_holder_id, created_at, id FROM entities WHERE account_holder_id = ANY($1) ORDER BY account_holder_id, created_at DESC, id DESC) SELECT"
        ));
        assert!(tokens.contains(
            "ORDER BY i.account_holder_id, i.created_at desc, i.id desc, i.id, e.sequence"
        ));
        assert!(tokens.contains(
            "order_by_cols : & [\"account_holder_id\" , \"created_at desc\" , \"id desc\"]"
        ));
    }
}

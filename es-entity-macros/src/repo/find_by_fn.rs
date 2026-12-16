use darling::ToTokens;
use proc_macro2::{Span, TokenStream};
use quote::{TokenStreamExt, quote};

use super::{options::*, scope::ScopeInfo};

pub struct FindByFn<'a> {
    in_op_only: bool,
    prefix: Option<&'a syn::LitStr>,
    entity: &'a syn::Ident,
    column: &'a Column,
    table_name: &'a str,
    delete: DeleteOption,
    any_nested: bool,
    post_hydrate_hook: bool,
    forgettable_table_name: Option<&'a str>,
    snapshot_table_name: Option<&'a str>,
    scope: Option<ScopeInfo<'a>>,
    #[cfg(feature = "instrument")]
    repo_name_snake: String,
}

impl<'a> FindByFn<'a> {
    pub fn new(column: &'a Column, opts: &'a RepositoryOptions) -> Self {
        Self {
            in_op_only: opts.in_op_only(),
            prefix: opts.table_prefix(),
            column,
            entity: opts.entity(),
            table_name: opts.table_name(),
            delete: opts.delete,
            any_nested: opts.any_nested(),
            post_hydrate_hook: opts.post_hydrate_hook.is_some(),
            forgettable_table_name: opts.forgettable_table_name(),
            snapshot_table_name: opts.snapshot_table_name(),
            scope: ScopeInfo::from_opts(opts),
            #[cfg(feature = "instrument")]
            repo_name_snake: opts.repo_name_snake_case(),
        }
    }

    /// Delegating methods for the generated `Scoped{Repo}` bound view: the
    /// same fns without the `scope` argument, forwarding `self.scope`.
    /// Empty for unscoped repos.
    pub fn scoped_delegates(&self) -> TokenStream {
        let mut tokens = TokenStream::new();
        if self.scope.is_none() {
            return tokens;
        }
        let entity = self.entity;
        let column_name = &self.column.name();
        let (_column_type, impl_expr, _access_expr) = &self.column.ty_for_find_by();
        let query_fn_generics = RepositoryOptions::query_fn_generics();
        let query_fn_op_arg = RepositoryOptions::query_fn_op_arg();
        let query_fn_op_traits = RepositoryOptions::query_fn_op_traits();

        for maybe in ["", "maybe_"] {
            let result_type = if maybe.is_empty() {
                quote! { #entity }
            } else {
                quote! { Option<#entity> }
            };
            for delete in [DeleteOption::No, DeleteOption::Soft] {
                let fn_name = syn::Ident::new(
                    &format!(
                        "{}find_by_{}{}",
                        maybe,
                        column_name,
                        delete.include_deletion_fn_postfix()
                    ),
                    Span::call_site(),
                );
                let fn_in_op = syn::Ident::new(
                    &format!(
                        "{}find_by_{}{}_in_op",
                        maybe,
                        column_name,
                        delete.include_deletion_fn_postfix()
                    ),
                    Span::call_site(),
                );

                let standalone = (!self.in_op_only).then(|| {
                    quote! {
                        pub async fn #fn_name(
                            &self,
                            #column_name: #impl_expr
                        ) -> Result<#result_type, es_entity::RepoFault> {
                            self.repo.#fn_name(self.scope, #column_name).await
                        }
                    }
                });

                tokens.append_all(quote! {
                    #standalone

                    pub async fn #fn_in_op #query_fn_generics(
                        &self,
                        #query_fn_op_arg,
                        #column_name: #impl_expr
                    ) -> Result<#result_type, es_entity::RepoFault>
                        where
                            OP: #query_fn_op_traits
                    {
                        self.repo.#fn_in_op(op, self.scope, #column_name).await
                    }
                });

                if delete == self.delete || self.delete == DeleteOption::SoftWithoutQueries {
                    break;
                }
            }
        }
        tokens
    }
}

impl ToTokens for FindByFn<'_> {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let entity = self.entity;
        let column_name = &self.column.name();
        let (column_type, impl_expr, access_expr) = &self.column.ty_for_find_by();
        let query_fn_generics = RepositoryOptions::query_fn_generics();
        let query_fn_op_arg = RepositoryOptions::query_fn_op_arg();
        let query_fn_op_traits = RepositoryOptions::query_fn_op_traits();
        let query_fn_get_op = RepositoryOptions::query_fn_get_op();

        let (scope_fn_arg, scope_fn_pass, scope_convert) = match &self.scope {
            Some(scope) => (scope.fn_arg(), scope.fn_pass(), scope.convert()),
            None => (quote! {}, quote! {}, quote! {}),
        };

        for maybe in ["", "maybe_"] {
            let result_type = if maybe.is_empty() {
                quote! { #entity }
            } else {
                quote! { Option<#entity> }
            };

            for delete in [DeleteOption::No, DeleteOption::Soft] {
                let fn_name = syn::Ident::new(
                    &format!(
                        "{}find_by_{}{}",
                        maybe,
                        column_name,
                        delete.include_deletion_fn_postfix()
                    ),
                    Span::call_site(),
                );
                let fn_in_op = syn::Ident::new(
                    &format!(
                        "{}find_by_{}{}_in_op",
                        maybe,
                        column_name,
                        delete.include_deletion_fn_postfix()
                    ),
                    Span::call_site(),
                );

                let query = format!(
                    r#"SELECT id FROM {} WHERE {} = $1{}"#,
                    self.table_name,
                    column_name,
                    if delete == DeleteOption::No {
                        self.delete.not_deleted_condition()
                    } else {
                        ""
                    }
                );

                let forgettable_tbl_arg = if let Some(tbl) = self.forgettable_table_name {
                    quote! { forgettable_tbl = #tbl, }
                } else {
                    quote! {}
                };
                let snapshot_tbl_arg = if let Some(tbl) = self.snapshot_table_name {
                    quote! { snapshot_tbl = #tbl, }
                } else {
                    quote! {}
                };

                let make_es_query = |query: &str, extra_args: &TokenStream| -> TokenStream {
                    if let Some(prefix) = self.prefix {
                        quote! {
                            es_entity::es_query!(
                                tbl_prefix = #prefix,
                                #forgettable_tbl_arg
                                #snapshot_tbl_arg
                                #query,
                                #column_name as &#column_type,
                                #extra_args
                            )
                        }
                    } else {
                        quote! {
                            es_entity::es_query!(
                                entity = #entity,
                                #forgettable_tbl_arg
                                #snapshot_tbl_arg
                                #query,
                                #column_name as &#column_type,
                                #extra_args
                            )
                        }
                    }
                };
                let es_query_call = make_es_query(&query, &quote! {});

                let fetch_method = if delete == DeleteOption::Soft && self.any_nested {
                    quote! { fetch_optional_include_deleted }
                } else {
                    quote! { fetch_optional }
                };
                let fetch_optional_call = if let Some(scope) = &self.scope {
                    scope.dispatch(quote! { #es_query_call.#fetch_method(op).await? }, |col| {
                        let scoped_query = format!(
                            r#"SELECT id FROM {} WHERE {} = $1 AND {}{}"#,
                            self.table_name,
                            column_name,
                            col.predicate(2),
                            if delete == DeleteOption::No {
                                self.delete.not_deleted_condition()
                            } else {
                                ""
                            }
                        );
                        let scoped_es_query_call = make_es_query(&scoped_query, &col.arg_tokens());
                        quote! { #scoped_es_query_call.#fetch_method(op).await? }
                    })
                } else {
                    quote! { #es_query_call.#fetch_method(op).await? }
                };

                let fetch_and_validate = if maybe.is_empty() {
                    let entity_name_str = entity.to_string();
                    let column_name_str = column_name.to_string();
                    let post_hydrate_check = if self.post_hydrate_hook {
                        quote! {
                            self.execute_post_hydrate_hook(&__entity)?;
                        }
                    } else {
                        quote! {}
                    };
                    quote! {
                        let __entity = #fetch_optional_call.ok_or_else(|| es_entity::NotFound::new(
                            #entity_name_str,
                            Some(#column_name_str),
                            {
                                use es_entity::ToNotFoundValueFallback;
                                es_entity::NotFoundValue(#column_name).to_not_found_value()
                            },
                        ))?;
                        #post_hydrate_check
                        Ok(__entity)
                    }
                } else {
                    let post_hydrate_check = if self.post_hydrate_hook {
                        quote! {
                            if let Some(ref __entity) = __result {
                                self.execute_post_hydrate_hook(__entity)?;
                            }
                        }
                    } else {
                        quote! {}
                    };
                    quote! {
                        let __result = #fetch_optional_call;
                        #post_hydrate_check
                        Ok(__result)
                    }
                };

                #[cfg(feature = "instrument")]
                let (instrument_attr_in_op, record_field, error_recording) = {
                    let entity_name = entity.to_string();
                    let repo_name = &self.repo_name_snake;
                    let span_name = format!("{}.{}find_by_{}", repo_name, maybe, column_name);
                    let field_name = format!("query_{}", column_name);
                    let field_ident = syn::Ident::new(&field_name, proc_macro2::Span::call_site());
                    (
                        quote! {
                            #[tracing::instrument(name = #span_name, skip_all, fields(entity = #entity_name, #field_ident = tracing::field::Empty, error = tracing::field::Empty, exception.message = tracing::field::Empty, exception.type = tracing::field::Empty))]
                        },
                        quote! {
                            tracing::Span::current().record(#field_name, tracing::field::debug(&#column_name));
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
                let (instrument_attr_in_op, record_field, error_recording) =
                    (quote! {}, quote! {}, quote! {});

                let standalone = (!self.in_op_only).then(|| {
                    quote! {
                        pub async fn #fn_name(
                            &self,
                            #scope_fn_arg
                            #column_name: #impl_expr
                        ) -> Result<#result_type, es_entity::RepoFault> {
                            self.#fn_in_op(#query_fn_get_op, #scope_fn_pass #column_name).await
                        }
                    }
                });

                tokens.append_all(quote! {
                    #standalone

                    #instrument_attr_in_op
                    pub async fn #fn_in_op #query_fn_generics(
                        &self,
                        #query_fn_op_arg,
                        #scope_fn_arg
                        #column_name: #impl_expr
                    ) -> Result<#result_type, es_entity::RepoFault>
                        where
                            OP: #query_fn_op_traits
                    {
                        let __result: Result<#result_type, es_entity::RepoFault> = async {
                            #scope_convert
                            let #column_name = #column_name.#access_expr;
                            #record_field
                            #fetch_and_validate
                        }.await;

                        #error_recording
                        __result
                    }
                });

                if delete == self.delete || self.delete == DeleteOption::SoftWithoutQueries {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::scope::ScopeCol;
    use super::*;
    use proc_macro2::Span;
    use syn::Ident;

    #[test]
    fn find_by_fn() {
        let column = Column::for_id(syn::parse_str("EntityId").unwrap());
        let entity = Ident::new("Entity", Span::call_site());

        let persist_fn = FindByFn {
            in_op_only: false,
            prefix: None,
            column: &column,
            entity: &entity,
            table_name: "entities",
            delete: DeleteOption::No,
            any_nested: false,
            post_hydrate_hook: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            scope: None,
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        persist_fn.to_tokens(&mut tokens);

        let expected = quote! {
            pub async fn find_by_id(
                &self,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Entity, es_entity::RepoFault> {
                self.find_by_id_in_op(self.pool(), id).await
            }

            pub async fn find_by_id_in_op<'a, OP>(
                &self,
                op: OP,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Entity, es_entity::RepoFault>
                where
                    OP: es_entity::IntoOneTimeExecutor<'a>
            {
                let __result: Result<Entity, es_entity::RepoFault> = async {
                    let id = id.borrow();
                    let __entity = es_entity::es_query!(
                        entity = Entity,
                        "SELECT id FROM entities WHERE id = $1",
                        id as &EntityId,
                    )
                    .fetch_optional(op).await?.ok_or_else(|| es_entity::NotFound::new(
                        "Entity",
                        Some("id"),
                        {
                                use es_entity::ToNotFoundValueFallback;
                                es_entity::NotFoundValue(id).to_not_found_value()
                            },
                    ))?;
                    Ok(__entity)
                }.await;

                __result
            }

            pub async fn maybe_find_by_id(
                &self,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Option<Entity>, es_entity::RepoFault> {
                self.maybe_find_by_id_in_op(self.pool(), id).await
            }

            pub async fn maybe_find_by_id_in_op<'a, OP>(
                &self,
                op: OP,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Option<Entity>, es_entity::RepoFault>
                where
                    OP: es_entity::IntoOneTimeExecutor<'a>
            {
                let __result: Result<Option<Entity>, es_entity::RepoFault> = async {
                    let id = id.borrow();
                    let __result = es_entity::es_query!(
                        entity = Entity,
                        "SELECT id FROM entities WHERE id = $1",
                        id as &EntityId,
                    )
                    .fetch_optional(op).await?;
                    Ok(__result)
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    #[test]
    fn find_by_fn_string_arg() {
        let column = Column::new(
            syn::Ident::new("email", proc_macro2::Span::call_site()),
            syn::parse_str("String").unwrap(),
        );
        let entity = Ident::new("Entity", Span::call_site());

        let persist_fn = FindByFn {
            in_op_only: false,
            prefix: None,
            column: &column,
            entity: &entity,
            table_name: "entities",
            delete: DeleteOption::No,
            any_nested: false,
            post_hydrate_hook: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            scope: None,
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        persist_fn.to_tokens(&mut tokens);

        let expected = quote! {
            pub async fn find_by_email(
                &self,
                email: impl std::convert::AsRef<str>
            ) -> Result<Entity, es_entity::RepoFault> {
                self.find_by_email_in_op(self.pool(), email).await
            }

            pub async fn find_by_email_in_op<'a, OP>(
                &self,
                op: OP,
                email: impl std::convert::AsRef<str>
            ) -> Result<Entity, es_entity::RepoFault>
                where
                    OP: es_entity::IntoOneTimeExecutor<'a>
            {
                let __result: Result<Entity, es_entity::RepoFault> = async {
                    let email = email.as_ref();
                    let __entity = es_entity::es_query!(
                        entity = Entity,
                        "SELECT id FROM entities WHERE email = $1",
                        email as &str,
                    )
                    .fetch_optional(op).await?.ok_or_else(|| es_entity::NotFound::new(
                        "Entity",
                        Some("email"),
                        {
                                use es_entity::ToNotFoundValueFallback;
                                es_entity::NotFoundValue(email).to_not_found_value()
                            },
                    ))?;
                    Ok(__entity)
                }.await;

                __result
            }

            pub async fn maybe_find_by_email(
                &self,
                email: impl std::convert::AsRef<str>
            ) -> Result<Option<Entity>, es_entity::RepoFault> {
                self.maybe_find_by_email_in_op(self.pool(), email).await
            }

            pub async fn maybe_find_by_email_in_op<'a, OP>(
                &self,
                op: OP,
                email: impl std::convert::AsRef<str>
            ) -> Result<Option<Entity>, es_entity::RepoFault>
                where
                    OP: es_entity::IntoOneTimeExecutor<'a>
            {
                let __result: Result<Option<Entity>, es_entity::RepoFault> = async {
                    let email = email.as_ref();
                    let __result = es_entity::es_query!(
                        entity = Entity,
                        "SELECT id FROM entities WHERE email = $1",
                        email as &str,
                    )
                    .fetch_optional(op).await?;
                    Ok(__result)
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    #[test]
    fn find_by_fn_with_soft_delete() {
        let column = Column::for_id(syn::parse_str("EntityId").unwrap());
        let entity = Ident::new("Entity", Span::call_site());

        let persist_fn = FindByFn {
            in_op_only: false,
            prefix: None,
            column: &column,
            entity: &entity,
            table_name: "entities",
            delete: DeleteOption::SoftWithoutQueries,
            any_nested: false,
            post_hydrate_hook: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            scope: None,
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        persist_fn.to_tokens(&mut tokens);

        let expected = quote! {
            pub async fn find_by_id(
                &self,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Entity, es_entity::RepoFault> {
                self.find_by_id_in_op(self.pool(), id).await
            }

            pub async fn find_by_id_in_op<'a, OP>(
                &self,
                op: OP,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Entity, es_entity::RepoFault>
                where
                    OP: es_entity::IntoOneTimeExecutor<'a>
            {
                let __result: Result<Entity, es_entity::RepoFault> = async {
                    let id = id.borrow();
                    let __entity = es_entity::es_query!(
                        entity = Entity,
                        "SELECT id FROM entities WHERE id = $1 AND deleted = FALSE",
                        id as &EntityId,
                    )
                    .fetch_optional(op).await?.ok_or_else(|| es_entity::NotFound::new(
                        "Entity",
                        Some("id"),
                        {
                                use es_entity::ToNotFoundValueFallback;
                                es_entity::NotFoundValue(id).to_not_found_value()
                            },
                    ))?;
                    Ok(__entity)
                }.await;

                __result
            }

            pub async fn maybe_find_by_id(
                &self,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Option<Entity>, es_entity::RepoFault> {
                self.maybe_find_by_id_in_op(self.pool(), id).await
            }

            pub async fn maybe_find_by_id_in_op<'a, OP>(
                &self,
                op: OP,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Option<Entity>, es_entity::RepoFault>
                where
                    OP: es_entity::IntoOneTimeExecutor<'a>
            {
                let __result: Result<Option<Entity>, es_entity::RepoFault> = async {
                    let id = id.borrow();
                    let __result = es_entity::es_query!(
                        entity = Entity,
                        "SELECT id FROM entities WHERE id = $1 AND deleted = FALSE",
                        id as &EntityId,
                    )
                    .fetch_optional(op).await?;
                    Ok(__result)
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    #[test]
    fn find_by_fn_with_soft_delete_include_deleted() {
        let column = Column::for_id(syn::parse_str("EntityId").unwrap());
        let entity = Ident::new("Entity", Span::call_site());

        let persist_fn = FindByFn {
            in_op_only: false,
            prefix: None,
            column: &column,
            entity: &entity,
            table_name: "entities",
            delete: DeleteOption::Soft,
            any_nested: false,
            post_hydrate_hook: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            scope: None,
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        persist_fn.to_tokens(&mut tokens);

        let token_str = tokens.to_string();
        assert!(token_str.contains("find_by_id_include_deleted"));
        assert!(token_str.contains("maybe_find_by_id_include_deleted"));
    }

    #[test]
    fn find_by_fn_with_soft_delete_nested_include_deleted() {
        let column = Column::for_id(syn::parse_str("EntityId").unwrap());
        let entity = Ident::new("Entity", Span::call_site());

        let persist_fn = FindByFn {
            in_op_only: false,
            prefix: None,
            column: &column,
            entity: &entity,
            table_name: "entities",
            delete: DeleteOption::Soft,
            any_nested: true,
            post_hydrate_hook: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            scope: None,
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        persist_fn.to_tokens(&mut tokens);

        let token_str = tokens.to_string();
        // _include_deleted variants with nested should use fetch_optional_include_deleted
        assert!(token_str.contains("fetch_optional_include_deleted"));
        // Normal variants should use regular fetch_optional
        assert!(token_str.contains("fetch_optional (op)"));
    }

    #[test]
    fn find_by_fn_nested() {
        let column = Column::for_id(syn::parse_str("EntityId").unwrap());
        let entity = Ident::new("Entity", Span::call_site());

        let persist_fn = FindByFn {
            in_op_only: false,
            prefix: None,
            column: &column,
            entity: &entity,
            table_name: "entities",
            delete: DeleteOption::No,
            any_nested: true,
            post_hydrate_hook: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            scope: None,
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };

        let mut tokens = TokenStream::new();
        persist_fn.to_tokens(&mut tokens);

        let expected = quote! {
            pub async fn find_by_id(
                &self,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Entity, es_entity::RepoFault> {
                self.find_by_id_in_op(self.pool(), id).await
            }

            pub async fn find_by_id_in_op<'a, OP>(
                &self,
                op: OP,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Entity, es_entity::RepoFault>
                where
                    OP: es_entity::IntoOneTimeExecutor<'a>
            {
                let __result: Result<Entity, es_entity::RepoFault> = async {
                    let id = id.borrow();
                    let __entity = es_entity::es_query!(
                        entity = Entity,
                        "SELECT id FROM entities WHERE id = $1",
                        id as &EntityId,
                    )
                    .fetch_optional(op).await?.ok_or_else(|| es_entity::NotFound::new(
                        "Entity",
                        Some("id"),
                        {
                                use es_entity::ToNotFoundValueFallback;
                                es_entity::NotFoundValue(id).to_not_found_value()
                            },
                    ))?;
                    Ok(__entity)
                }.await;

                __result
            }

            pub async fn maybe_find_by_id(
                &self,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Option<Entity>, es_entity::RepoFault> {
                self.maybe_find_by_id_in_op(self.pool(), id).await
            }

            pub async fn maybe_find_by_id_in_op<'a, OP>(
                &self,
                op: OP,
                id: impl std::borrow::Borrow<EntityId>
            ) -> Result<Option<Entity>, es_entity::RepoFault>
                where
                    OP: es_entity::IntoOneTimeExecutor<'a>
            {
                let __result: Result<Option<Entity>, es_entity::RepoFault> = async {
                    let id = id.borrow();
                    let __result = es_entity::es_query!(
                        entity = Entity,
                        "SELECT id FROM entities WHERE id = $1",
                        id as &EntityId,
                    )
                    .fetch_optional(op).await?;
                    Ok(__result)
                }.await;

                __result
            }
        };

        assert_eq!(tokens.to_string(), expected.to_string());
    }

    /// Whitespace-insensitive token comparison: `quote!` and `syn::parse_str`
    /// space `>>` differently.
    fn squash(s: &str) -> String {
        s.chars().filter(|c| !c.is_whitespace()).collect()
    }

    fn occurrences(out: &str, tokens: TokenStream) -> usize {
        squash(out).matches(&squash(&tokens.to_string())).count()
    }

    fn find_by_tokens(column_ty: &str, scope: Option<ScopeInfo<'_>>) -> String {
        let column = Column::new(
            syn::Ident::new("locator", Span::call_site()),
            syn::parse_str(column_ty).unwrap(),
        );
        let entity = Ident::new("Entity", Span::call_site());
        let find_by = FindByFn {
            in_op_only: false,
            prefix: None,
            column: &column,
            entity: &entity,
            table_name: "entities",
            delete: DeleteOption::No,
            any_nested: false,
            post_hydrate_hook: false,
            forgettable_table_name: None,
            snapshot_table_name: None,
            scope,
            #[cfg(feature = "instrument")]
            repo_name_snake: "test_repo".to_string(),
        };
        let mut tokens = TokenStream::new();
        find_by.to_tokens(&mut tokens);
        tokens.to_string()
    }

    /// An `Option<T>` column is looked up by `T`: the SQL is `col = $1`, never
    /// the null-safe (non-sargable) comparison, and the parameter is the inner
    /// type.
    #[test]
    fn find_by_option_column_takes_the_inner_type() {
        let out = find_by_tokens("Option<PaymentId>", None);

        assert_eq!(
            occurrences(
                &out,
                quote! { locator: impl std::borrow::Borrow<PaymentId> }
            ),
            4,
            "{out}"
        );
        assert!(!out.contains("Borrow < Option"), "{out}");
        assert_eq!(
            out.matches("\"SELECT id FROM entities WHERE locator = $1\"")
                .count(),
            2,
            "{out}"
        );
        assert_eq!(
            occurrences(&out, quote! { locator as &PaymentId }),
            2,
            "{out}"
        );
        assert!(!out.contains("DISTINCT FROM"), "{out}");
    }

    #[test]
    fn find_by_option_string_column_takes_asref_str() {
        let out = find_by_tokens("Option<String>", None);

        assert_eq!(
            occurrences(&out, quote! { locator: impl std::convert::AsRef<str> }),
            4,
            "{out}"
        );
        assert_eq!(occurrences(&out, quote! { locator as &str }), 2, "{out}");
        assert!(out.contains("\"SELECT id FROM entities WHERE locator = $1\""));
        assert!(!out.contains("DISTINCT FROM"), "{out}");
    }

    #[test]
    fn find_by_scoped_option_column_conjoins_the_scope() {
        let scope_col = syn::Ident::new("partner_id", Span::call_site());
        let scope = ScopeInfo {
            scope_ty: syn::Ident::new("EntityScope", Span::call_site()),
            cols: vec![ScopeCol {
                variant: syn::Ident::new("PartnerId", Span::call_site()),
                column_name: &scope_col,
                column_ty: syn::parse_str("PartnerId").unwrap(),
            }],
        };
        let out = find_by_tokens("Option<String>", Some(scope));

        // `All` arm: the unscoped query. Scoped arm: `col = $1 AND scope = $2`.
        assert_eq!(
            out.matches("\"SELECT id FROM entities WHERE locator = $1\"")
                .count(),
            2,
            "{out}"
        );
        assert_eq!(
            out.matches("\"SELECT id FROM entities WHERE locator = $1 AND partner_id = $2\"")
                .count(),
            2,
            "{out}"
        );
        assert!(!out.contains("DISTINCT FROM"), "{out}");
    }

    /// A column whose type is not syntactically `Option` is untouched.
    #[test]
    fn find_by_non_option_column_is_unchanged() {
        let out = find_by_tokens("PaymentId", None);
        assert_eq!(
            occurrences(
                &out,
                quote! { locator: impl std::borrow::Borrow<PaymentId> }
            ),
            4,
            "{out}"
        );
        assert!(out.contains("\"SELECT id FROM entities WHERE locator = $1\""));
    }
}

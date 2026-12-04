use convert_case::{Case, Casing};
use darling::{FromDeriveInput, FromVariant, ast};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Field, Ident, Path};

use crate::classify;
use crate::std_error::{self, DisplayDefault, Unit};

#[derive(Debug, FromDeriveInput)]
#[darling(attributes(rejection), supports(enum_any, struct_any))]
struct RejectionInput {
    ident: Ident,
    data: ast::Data<RejectionVariant, ()>,
    #[darling(default)]
    code_prefix: Option<String>,
    /// Required for a struct: there is no variant to carry a leaf code.
    #[darling(default)]
    code: Option<String>,
    #[darling(default)]
    level: Option<String>,
    /// Overrides the catalogue description, which otherwise is the first
    /// paragraph of the `///` doc comment, else `None`.
    #[darling(default)]
    description: Option<String>,
    /// Emits `From<Payload>`, with the payload also `source()`'s default.
    #[darling(default)]
    from: bool,
    /// `error = manual`: this type's `Display`/`Error` come from elsewhere
    /// (`thiserror`, or by hand); errlanes emits neither.
    #[darling(default)]
    error: Option<Path>,
    /// Opt into Creusot contracts for the generated code. Read by
    /// `derive(Lift)` too. The generated code names `::creusot_std` behind
    /// `cfg(creusot)`, so the consuming crate must depend on it.
    #[darling(default)]
    creusot: bool,
}

/// The derives on a generated code enum. Written as full paths so they stay
/// unambiguous next to a glob import that brings its own `Clone` or
/// `PartialEq` derive into scope (`creusot_std::prelude::*` does).
///
/// With `#[rejection(creusot)]` and under `cfg(creusot)`, `PartialEq` comes
/// from Creusot's derive, whose `eq` carries the contract Creusot's
/// `PartialEq` requires and is proved against it, and `Hash` comes from
/// [`creusot_model`]. A normal build gets the same derives either way.
///
/// `creusot` is the type's opt-in, known when the derive expands. The
/// `cfg(creusot)` in the output is the consumer's build, which a proc macro
/// cannot read and so leaves to the compiler. Both are needed: the Creusot
/// derive names `::creusot_std`, which only an opted-in crate can resolve.
fn code_derives(creusot: bool) -> TokenStream {
    let eq_and_hash = if creusot {
        quote! {
            #[cfg_attr(not(creusot), derive(::core::cmp::PartialEq, ::core::hash::Hash))]
            #[cfg_attr(creusot, derive(::creusot_std::std::cmp::PartialEq))]
        }
    } else {
        quote! {
            #[derive(::core::cmp::PartialEq, ::core::hash::Hash)]
        }
    };
    quote! {
        #[derive(
            ::core::fmt::Debug,
            ::core::clone::Clone,
            ::core::marker::Copy,
            ::core::cmp::Eq,
        )]
        #eq_and_hash
    }
}

/// What a generated code enum needs under Creusot, behind `cfg(creusot)`.
///
/// Its logical model is the value itself. Creusot's contract for
/// `PartialEq::eq` is stated over this model.
///
/// Its `Hash` is written out and trusted, with no contract: Creusot has no
/// specification for `Hash`, so it cannot verify the derived one. It hashes
/// the code string, which agrees with `Eq` (equal codes have equal strings).
fn creusot_model(code_ident: &Ident) -> TokenStream {
    quote! {
        #[cfg(creusot)]
        impl ::creusot_std::model::DeepModel for #code_ident {
            type DeepModelTy = #code_ident;

            #[::creusot_std::macros::logic(open)]
            fn deep_model(self) -> #code_ident {
                self
            }
        }

        #[cfg(creusot)]
        impl ::core::hash::Hash for #code_ident {
            #[::creusot_std::macros::trusted]
            fn hash<H: ::core::hash::Hasher>(&self, state: &mut H) {
                ::core::hash::Hash::hash(
                    ::core::convert::Into::<&'static str>::into(*self),
                    state,
                )
            }
        }
    }
}

/// The generated functions Creusot verifies: `Rejection::code` and `level`,
/// `RejectionMetadata::field_code` and `field_level`, and the code's
/// conversion to `&'static str`. The first four carry a generated contract;
/// the conversion carries none, because Creusot does not accept a string
/// literal in a specification.
const VERIFIED_FNS: &[&str] = &["code", "level", "field_code", "field_level", "from"];

/// Marks each generated `const`, and each function and constant of each
/// generated `impl`, in `tokens` as `#[trusted]` for Creusot, when the type
/// opted in with `#[rejection(creusot)]`. The functions in [`VERIFIED_FNS`]
/// are left alone. The rest are the items Creusot cannot translate (the code
/// catalogue, `Display`, `Error`) and none of them carries a contract, so
/// nothing is assumed about them. Scoping the trust here keeps the module
/// that holds the type untrusted, so the generated contracts are proved.
///
/// A trusted contract would be assumed instead of proved, so an item that
/// carries one is an error here rather than being marked.
fn creusot_trusted(creusot: bool, tokens: TokenStream) -> syn::Result<TokenStream> {
    if !creusot {
        return Ok(tokens);
    }
    let mut file: syn::File = syn::parse2(tokens)?;
    let trusted: syn::Attribute =
        syn::parse_quote!(#[cfg_attr(creusot, ::creusot_std::macros::trusted)]);
    let trust = |attrs: &mut Vec<syn::Attribute>| -> syn::Result<()> {
        if let Some(contract) = attrs.iter().find(|attr| {
            let text = quote!(#attr).to_string();
            text.contains("ensures") || text.contains("requires")
        }) {
            return Err(syn::Error::new_spanned(
                contract,
                "errlanes: a generated item with a Creusot contract must not be `#[trusted]`",
            ));
        }
        attrs.push(trusted.clone());
        Ok(())
    };
    for item in &mut file.items {
        match item {
            syn::Item::Const(item) => trust(&mut item.attrs)?,
            syn::Item::Impl(item) => {
                for member in &mut item.items {
                    match member {
                        syn::ImplItem::Fn(member)
                            if VERIFIED_FNS.contains(&member.sig.ident.to_string().as_str()) => {}
                        syn::ImplItem::Fn(member) => trust(&mut member.attrs)?,
                        syn::ImplItem::Const(member) => trust(&mut member.attrs)?,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(quote! { #file })
}

/// The Creusot postcondition of a `code` that forwards to `source_fn(arg)` and
/// wraps what it returns in `wrap`: the result is `wrap(c)` for some `c` that
/// `source_fn`'s own postcondition allows. `FnExt` is named by path because
/// the consumer's module need not import it.
fn forwarded_code_spec(
    source_fn: &TokenStream,
    arg: &TokenStream,
    source_code: &TokenStream,
    wrap: &TokenStream,
) -> TokenStream {
    quote! {
        exists<c: #source_code>
            ::creusot_std::std::ops::FnExt::postcondition(#source_fn, (#arg,), c)
            && result == #wrap(c)
    }
}

/// The Creusot postcondition of a `level` that returns `source_fn(arg)`.
fn forwarded_level_spec(source_fn: &TokenStream, arg: &TokenStream) -> TokenStream {
    quote! {
        ::creusot_std::std::ops::FnExt::postcondition(#source_fn, (#arg,), result)
    }
}

impl RejectionInput {
    fn error_manual(&self) -> darling::Result<bool> {
        match &self.error {
            None => Ok(false),
            Some(p) if p.is_ident("manual") => Ok(true),
            Some(p) => Err(darling::Error::custom(
                "unknown `error` value, expected `error = manual`",
            )
            .with_span(p)),
        }
    }
}

fn level_expr(level: &Option<String>, span: &Ident) -> darling::Result<TokenStream> {
    Ok(match level.as_deref() {
        Some("trace") => quote! { errlanes::Level::Trace },
        Some("debug") => quote! { errlanes::Level::Debug },
        Some("info") => quote! { errlanes::Level::Info },
        Some("warn") | None => quote! { errlanes::Level::Warn },
        Some("error") => quote! { errlanes::Level::Error },
        Some(other) => {
            return Err(darling::Error::custom(format!(
                "unknown rejection level `{other}`, expected one of trace/debug/info/warn/error"
            ))
            .with_span(span));
        }
    })
}

#[derive(Debug, FromVariant)]
#[darling(attributes(rejection))]
struct RejectionVariant {
    ident: Ident,
    fields: ast::Fields<Field>,
    #[darling(default)]
    code: Option<String>,
    #[darling(default)]
    delegate: bool,
    #[darling(default)]
    code_and_level_from: Option<Path>,
    #[darling(default)]
    #[allow(dead_code)]
    origin: Option<String>,
    #[darling(default)]
    level: Option<String>,
    /// Leaf only: overrides the catalogue description, which otherwise is the
    /// first paragraph of the `///` doc comment, else `None`.
    #[darling(default)]
    description: Option<String>,
    /// Emits `From<Payload>`, with the payload also `source()`'s default.
    #[darling(default)]
    from: bool,
}

/// `Some("..")` / `None` as tokens for `CodeInfo::description`.
fn description_tokens(description: &Option<String>) -> TokenStream {
    match description {
        Some(d) => quote! { Some(#d) },
        None => quote! { None },
    }
}

/// `description = ".."`, else the first paragraph of the leaf's `///` doc
/// comment, else nothing. The `#[error("..")]` literal is a `Display`
/// template, never catalogue prose.
fn leaf_description(description: &Option<String>, attrs: &[syn::Attribute]) -> Option<String> {
    description.clone().or_else(|| doc_summary(attrs))
}

/// The first paragraph of a `///` doc comment, its lines joined by a space.
fn doc_summary(attrs: &[syn::Attribute]) -> Option<String> {
    let mut lines = Vec::new();
    for attr in attrs.iter().filter(|a| a.path().is_ident("doc")) {
        let syn::Meta::NameValue(syn::MetaNameValue {
            value:
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }),
            ..
        }) = &attr.meta
        else {
            continue;
        };
        // A bare `///` is `#[doc = ""]`, which has no `lines()` at all, so
        // treat the empty value itself as one blank line.
        let value = s.value();
        for line in value.lines().chain(value.is_empty().then_some("")) {
            let line = line.trim();
            if !line.is_empty() {
                lines.push(line.to_string());
            } else if !lines.is_empty() {
                return Some(lines.join(" "));
            }
        }
    }
    (!lines.is_empty()).then(|| lines.join(" "))
}

struct SharedCode {
    code: String,
    level: TokenStream,
    description: TokenStream,
}

impl RejectionVariant {
    fn takes_own_code(&self) -> bool {
        self.code.is_some() || self.delegate || self.code_and_level_from.is_some()
    }

    fn is_delegating(&self) -> bool {
        self.delegate
    }

    fn delegate_ty(&self) -> Option<&syn::Type> {
        self.is_delegating().then(|| &self.fields.fields[0].ty)
    }

    fn level_expr(&self) -> TokenStream {
        match self.level.as_deref() {
            Some("trace") => quote! { errlanes::Level::Trace },
            Some("debug") => quote! { errlanes::Level::Debug },
            Some("info") => quote! { errlanes::Level::Info },
            Some("warn") | None => quote! { errlanes::Level::Warn },
            Some("error") => quote! { errlanes::Level::Error },
            Some(other) => {
                let msg = format!(
                    "unknown rejection level `{other}`, expected one of trace/debug/info/warn/error"
                );
                quote! { compile_error!(#msg) }
            }
        }
    }

    fn leaf_code(&self, prefix: &Option<String>) -> String {
        match &self.code {
            Some(c) => c.clone(),
            None => {
                let base = self.ident.to_string().to_case(Case::Constant);
                match prefix {
                    Some(p) => format!("{p}{base}"),
                    None => base,
                }
            }
        }
    }
}

pub fn derive(ast: &syn::DeriveInput) -> darling::Result<TokenStream> {
    let input = RejectionInput::from_derive_input(ast)?;
    let ident = &input.ident;
    let code_ident = quote::format_ident!("{}Code", ident);

    let variants = match &input.data {
        ast::Data::Enum(v) => v,
        ast::Data::Struct(_) => {
            // A struct is one outcome: no variant to carry a leaf code, no
            // composition schema (that is enum-only — a struct cannot be a
            // diamond's source or destination).
            let code = input.code.clone().ok_or_else(|| {
                darling::Error::custom(
                    "a rejection struct requires #[rejection(code = \"..\")]: there is no \
                     variant to derive one from",
                )
                .with_span(&input.ident)
            })?;
            let level = level_expr(&input.level, ident)?;
            let error_manual = input.error_manual()?;
            let syn::Data::Struct(raw) = &ast.data else {
                unreachable!()
            };

            // With `error = manual` the `#[error]` attribute belongs to
            // `thiserror`, not us: no literal to read.
            let error = if error_manual {
                None
            } else {
                std_error::take_error_lit(&ast.attrs).map_err(darling::Error::from)?
            };
            let description = description_tokens(&leaf_description(&input.description, &ast.attrs));

            let mut out = TokenStream::new();
            let from_payload = if input.from {
                let payload =
                    classify::payload_field(&raw.fields, ident, "`#[rejection(from)]` on a struct")
                        .map_err(darling::Error::from)?;
                out.extend(
                    classify::from_impl(
                        ident,
                        &ast.generics,
                        None,
                        &payload,
                        ident,
                        input.creusot,
                    )
                    .map_err(darling::Error::from)?,
                );
                Some(payload)
            } else {
                None
            };

            if input.creusot {
                out.extend(creusot_model(&code_ident));
            }
            let code_derives = code_derives(input.creusot);
            out.extend(quote! {
                #code_derives
                pub enum #code_ident { #ident }
            });
            let (code_contract, level_contract) = if input.creusot {
                (
                    quote! {
                        #[cfg_attr(creusot, ::creusot_std::macros::ensures(
                            result == #code_ident::#ident
                        ))]
                    },
                    quote! {
                        #[cfg_attr(creusot, ::creusot_std::macros::ensures(result == #level))]
                    },
                )
            } else {
                (TokenStream::new(), TokenStream::new())
            };
            let mut untranslated = quote! {
                impl #code_ident {
                    pub const ALL: &'static [&'static str] = &[#code];
                }

                impl errlanes::RejectionCode for #code_ident {
                    const CODES: &'static [errlanes::CodeInfo] = &[errlanes::CodeInfo {
                        code: #code,
                        description: #description,
                    }];
                }

                impl std::fmt::Display for #code_ident {
                    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str((*self).into())
                    }
                }

                impl From<#code_ident> for &'static str {
                    fn from(code: #code_ident) -> &'static str {
                        match code {
                            #code_ident::#ident => #code,
                        }
                    }
                }

                impl errlanes::Rejection for #ident {
                    type Code = #code_ident;

                    #code_contract
                    fn code(&self) -> #code_ident {
                        #code_ident::#ident
                    }

                    #level_contract
                    fn level(&self) -> errlanes::Level {
                        #level
                    }
                }
            };

            if !error_manual {
                std_error::reject_from_field_attr(&raw.fields).map_err(darling::Error::from)?;
                let source = match &from_payload {
                    Some(p) => {
                        let name = std_error::field_binding(&raw.fields, p.index);
                        Some(quote! { #name })
                    }
                    None => std_error::marked_source(&raw.fields, ident)
                        .map_err(darling::Error::from)?,
                };
                let pat = std_error::bind_pattern(quote! { Self }, &raw.fields);
                // `Rejection`'s own impl doesn't infer generic bounds the
                // way `Classify`'s does (that's `classify.rs`'s doing, not
                // this derive's), so the `extra` bounds `emit` returns
                // alongside its tokens have nowhere to go here.
                let (display_tokens, _extra) = std_error::emit(
                    ident,
                    &ast.generics,
                    DisplayDefault::Code,
                    &[Unit {
                        pat,
                        fields: &raw.fields,
                        error,
                        name: ident.clone(),
                        source,
                    }],
                )
                .map_err(darling::Error::from)?;
                untranslated.extend(display_tokens);
            }
            out.extend(creusot_trusted(input.creusot, untranslated).map_err(darling::Error::from)?);

            return Ok(out);
        }
    };
    let schema = crate::composition::schema(ast).map_err(darling::Error::from)?;
    let error_manual = input.error_manual()?;

    let shared = match &input.code {
        None => None,
        Some(code) => {
            if input.code_prefix.is_some() {
                return Err(darling::Error::custom(
                    "`code_prefix` and an enum-level `code` conflict: the prefix is for \
                     per-variant generated codes, a shared code is spelled in full",
                )
                .with_span(&input.ident));
            }
            if variants.is_empty() {
                return Err(darling::Error::custom(
                    "an enum-level `code` on an enum without variants: an empty family has no \
                     rejection to report",
                )
                .with_span(&input.ident));
            }
            if variants.iter().all(|v| v.takes_own_code()) {
                return Err(darling::Error::custom(
                    "the enum-level `code` is unused: every variant declares its own `code`, \
                     `code_and_level_from` or `delegate`",
                )
                .with_span(&input.ident));
            }
            if let Some(clash) = variants
                .iter()
                .find(|v| v.takes_own_code() && v.ident == *ident)
            {
                return Err(darling::Error::custom(
                    "a variant that declares its own code cannot be named like its enum: the \
                     shared code's variant in the code type is named after the enum",
                )
                .with_span(&clash.ident));
            }
            Some(SharedCode {
                code: code.clone(),
                level: level_expr(&input.level, ident)?,
                description: description_tokens(&leaf_description(&input.description, &ast.attrs)),
            })
        }
    };
    let mut shared_code_variant_emitted = false;

    let mut code_variants = Vec::new();
    let mut into_str_arms = Vec::new();
    let mut code_match_arms = Vec::new();
    let mut level_match_arms = Vec::new();
    let mut code_spec_arms = Vec::new();
    let mut level_spec_arms = Vec::new();
    let mut code_parts = Vec::new();
    let mut from_impls = TokenStream::new();
    let mut display_units = Vec::new();

    let syn::Data::Enum(raw) = &ast.data else {
        unreachable!()
    };
    let mut metadata = TokenStream::new();
    for (v, raw) in variants.iter().zip(&raw.variants) {
        if let Some(source) = &v.code_and_level_from {
            if source.segments.len() < 2 {
                return Err(darling::Error::custom(
                    "code_and_level_from requires a qualified source variant: Source::Variant",
                )
                .with_span(source));
            }
            if v.code.is_some() || v.level.is_some() || v.delegate {
                return Err(darling::Error::custom(
                    "code_and_level_from conflicts with code, level, and delegate; choose source metadata or local metadata",
                )
                .with_span(&v.ident));
            }
        }
        if v.delegate
            && (v.code.is_some()
                || v.level.is_some()
                || v.fields.style != ast::Style::Tuple
                || v.fields.fields.len() != 1)
        {
            return Err(darling::Error::custom(
                "delegate requires exactly one tuple field and conflicts with leaf code/level",
            )
            .with_span(&v.ident));
        }
        let variant_ident = &v.ident;
        let id = crate::composition::variant_id(&variant_ident.to_string());
        let fields: Vec<_> = v
            .fields
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| {
                f.ident
                    .clone()
                    .unwrap_or_else(|| quote::format_ident!("field_{i}"))
            })
            .collect();
        let types: Vec<_> = v.fields.fields.iter().map(|f| &f.ty).collect();
        let pat = match v.fields.style {
            ast::Style::Unit => quote!(Self::#variant_ident),
            ast::Style::Tuple => quote!(Self::#variant_ident(#(#fields),*)),
            ast::Style::Struct => quote!(Self::#variant_ident { #(#fields),* }),
        };

        let payload = if v.delegate || v.from {
            Some(
                classify::payload_field(
                    &raw.fields,
                    variant_ident,
                    if v.delegate {
                        "`delegate`"
                    } else {
                        "`#[rejection(from)]` on a variant"
                    },
                )
                .map_err(darling::Error::from)?,
            )
        } else {
            None
        };
        if v.from {
            from_impls.extend(
                classify::from_impl(
                    ident,
                    &ast.generics,
                    Some(variant_ident),
                    payload.as_ref().unwrap(),
                    variant_ident,
                    input.creusot,
                )
                .map_err(darling::Error::from)?,
            );
        }
        // `error = manual` hands `#[error]` to `thiserror`: nothing to read.
        let error = if error_manual {
            None
        } else {
            std_error::reject_from_field_attr(&raw.fields).map_err(darling::Error::from)?;
            std_error::take_error_lit(&raw.attrs).map_err(darling::Error::from)?
        };
        if !error_manual {
            let source = match &payload {
                Some(p) => {
                    let name = std_error::field_binding(&raw.fields, p.index);
                    Some(quote! { #name })
                }
                None => std_error::marked_source(&raw.fields, variant_ident)
                    .map_err(darling::Error::from)?,
            };
            display_units.push(Unit {
                pat: pat.clone(),
                fields: &raw.fields,
                error: error.clone(),
                name: variant_ident.clone(),
                source,
            });
        }

        let mut code_and_level_from = v.code_and_level_from.clone();
        // A whole-value `#[lift(Payload)]` (one segment: a struct source, no
        // variant to take code and level from) identifies its metadata source the same
        // way `delegate` does — by the field's own `Rejection` impl, not by
        // a variant's `RejectionMetadata<ID>` — since there is no variant ID
        // to look one up by.
        let mut whole_value_source: Option<Path> = None;
        // Lift owns conversion generation. Its mapping also identifies the
        // default metadata source; no Lift implementation is required here.
        let takes_shared = shared.is_some() && !v.takes_own_code();
        if code_and_level_from.is_none() && v.code.is_none() && !v.delegate && !takes_shared {
            let mappings: Vec<_> = raw
                .attrs
                .iter()
                .filter(|a| a.path().is_ident("lift"))
                .map(|a| a.parse_args::<crate::lift::Mapping>())
                .collect::<syn::Result<_>>()
                .map_err(darling::Error::from)?;
            // Converted fields cannot stand in for the source variant's fields
            // when evaluating metadata, even if only the level is overridden.
            if mappings.iter().any(|mapping| mapping.into) {
                return Err(darling::Error::custom(
                    "an `into` lift requires an explicit rejection code or \
                     `#[rejection(delegate)]`",
                )
                .with_span(&v.ident));
            }
            if mappings.iter().any(|mapping| mapping.case.leaf_is_braced()) {
                return Err(darling::Error::custom(
                    "a lift arm with a braced leaf drops or rebuilds the payload and \
                     requires an explicit rejection code or `#[rejection(delegate)]`",
                )
                .with_span(&v.ident));
            }
            if v.level.is_none() && mappings.len() > 1 {
                return Err(darling::Error::custom(
                    "multiple source variants require an explicit canonical rejection code",
                )
                .with_span(&v.ident));
            }
            if let Some(mapping) = mappings.into_iter().next() {
                // A `field =` projection, like a `with =` mapper, breaks the
                // assumption metadata forwarding relies on: that the
                // destination's own fields mirror the source variant's
                // fields exactly, so they can stand in for them when asking
                // the source `RejectionMetadata` for its code/level. A
                // projection keeps only the one named field, not the whole
                // source payload, so there is nothing of the right shape to
                // `code_and_level_from` with — same restriction, same message family.
                if v.level.is_none() {
                    if mapping.with.is_none() && mapping.field.is_none() {
                        if mapping.case.leaf_path().segments.len() >= 2 {
                            code_and_level_from = Some(mapping.case.leaf_path().clone());
                        } else {
                            whole_value_source = Some(mapping.case.leaf_path().clone());
                        }
                    } else {
                        return Err(darling::Error::custom(
                            "a payload mapper or a `field` projection requires an explicit \
                             rejection code",
                        )
                        .with_span(&v.ident));
                    }
                }
            }
        }
        let forwards_to = |target: &dyn std::fmt::Display| {
            darling::Error::custom(format!(
                "`description` belongs on the leaf that owns the code; this variant forwards \
                 to `{}`",
                target.to_string().replace(' ', "")
            ))
            .with_span(&v.ident)
        };
        // `code_spec` / `level_spec` restate `code` / `level` as a Creusot
        // postcondition over `result`. A leaf names its value. A forwarding
        // arm says the result is whatever the source's function returns, in
        // terms of that function's own postcondition.
        let (code, level, variant_codes, code_spec, level_spec) = if let (true, Some(shared)) =
            (takes_shared, &shared)
        {
            if v.description.is_some() {
                return Err(darling::Error::custom(
                    "one code, one description: this variant takes the enum's shared `code`, \
                     so its description is the enum-level one",
                )
                .with_span(&v.ident));
            }
            if !shared_code_variant_emitted {
                shared_code_variant_emitted = true;
                code_variants.push(quote!(#ident));
                let shared_code = &shared.code;
                into_str_arms.push(quote!(#code_ident::#ident => #shared_code));
            }
            let shared_code = &shared.code;
            let description = &shared.description;
            let level = if v.level.is_some() {
                v.level_expr()
            } else {
                shared.level.clone()
            };
            (
                quote!(#code_ident::#ident),
                level.clone(),
                quote!(&[errlanes::CodeInfo { code: #shared_code, description: #description }]),
                quote!(result == #code_ident::#ident),
                quote!(result == #level),
            )
        } else if let Some(mut source) = code_and_level_from {
            if v.description.is_some() {
                return Err(forwards_to(&quote!(#source)));
            }
            let source_variant = source.segments.pop().unwrap().ident;
            source.segments.pop_punct();
            let source_id = crate::composition::variant_id(&source_variant.to_string());
            code_variants.push(quote!(#variant_ident(<#source as errlanes::Rejection>::Code)));
            into_str_arms.push(quote!(#code_ident::#variant_ident(inner) => inner.into()));
            (
                quote!(#code_ident::#variant_ident(<#source as errlanes::RejectionMetadata<#source_id>>::field_code((#(#fields,)*)))),
                quote!(<#source as errlanes::RejectionMetadata<#source_id>>::field_level((#(#fields,)*))),
                quote!(<#source as errlanes::RejectionMetadata<#source_id>>::CODES),
                forwarded_code_spec(
                    &quote!(<#source as errlanes::RejectionMetadata<#source_id>>::field_code),
                    &quote!((#(#fields,)*)),
                    &quote!(<#source as errlanes::Rejection>::Code),
                    &quote!(#code_ident::#variant_ident),
                ),
                forwarded_level_spec(
                    &quote!(<#source as errlanes::RejectionMetadata<#source_id>>::field_level),
                    &quote!((#(#fields,)*)),
                ),
            )
        } else if let Some(source) = &whole_value_source {
            if v.description.is_some() {
                return Err(forwards_to(&quote!(#source)));
            }
            let Some(inner) = fields.first() else {
                return Err(darling::Error::custom(
                    "a whole-value `#[lift(Source)]` (naming a registered source with no \
                     variant) needs exactly one field to hold the source value",
                )
                .with_span(&v.ident));
            };
            code_variants.push(quote!(#variant_ident(<#source as errlanes::Rejection>::Code)));
            into_str_arms.push(quote!(#code_ident::#variant_ident(inner) => inner.into()));
            (
                quote!(#code_ident::#variant_ident(<#source as errlanes::Rejection>::code(#inner))),
                quote!(<#source as errlanes::Rejection>::level(#inner)),
                quote!(<<#source as errlanes::Rejection>::Code as errlanes::RejectionCode>::CODES),
                forwarded_code_spec(
                    &quote!(<#source as errlanes::Rejection>::code),
                    &quote!(#inner),
                    &quote!(<#source as errlanes::Rejection>::Code),
                    &quote!(#code_ident::#variant_ident),
                ),
                forwarded_level_spec(
                    &quote!(<#source as errlanes::Rejection>::level),
                    &quote!(#inner),
                ),
            )
        } else if let Some(inner_ty) = v.delegate_ty() {
            if v.description.is_some() {
                return Err(forwards_to(&quote!(#inner_ty)));
            }
            let inner = &fields[0];
            code_variants.push(quote!(#variant_ident(<#inner_ty as errlanes::Rejection>::Code)));
            into_str_arms.push(quote!(#code_ident::#variant_ident(inner) => inner.into()));
            (
                quote!(#code_ident::#variant_ident(<#inner_ty as errlanes::Rejection>::code(#inner))),
                quote!(<#inner_ty as errlanes::Rejection>::level(#inner)),
                quote!(<<#inner_ty as errlanes::Rejection>::Code as errlanes::RejectionCode>::CODES),
                forwarded_code_spec(
                    &quote!(<#inner_ty as errlanes::Rejection>::code),
                    &quote!(#inner),
                    &quote!(<#inner_ty as errlanes::Rejection>::Code),
                    &quote!(#code_ident::#variant_ident),
                ),
                forwarded_level_spec(
                    &quote!(<#inner_ty as errlanes::Rejection>::level),
                    &quote!(#inner),
                ),
            )
        } else {
            code_variants.push(quote!(#variant_ident));
            let leaf = v.leaf_code(&input.code_prefix);
            into_str_arms.push(quote!(#code_ident::#variant_ident => #leaf));
            let description = description_tokens(&leaf_description(&v.description, &raw.attrs));
            let level = v.level_expr();
            (
                quote!(#code_ident::#variant_ident),
                level.clone(),
                quote!(&[errlanes::CodeInfo { code: #leaf, description: #description }]),
                quote!(result == #code_ident::#variant_ident),
                quote!(result == #level),
            )
        };
        let (field_code_contract, field_level_contract) = if input.creusot {
            (
                quote! {
                    #[cfg_attr(creusot, ::creusot_std::macros::ensures(
                        match fields { (#(#fields,)*) => #code_spec }
                    ))]
                },
                quote! {
                    #[cfg_attr(creusot, ::creusot_std::macros::ensures(
                        match fields { (#(#fields,)*) => #level_spec }
                    ))]
                },
            )
        } else {
            (TokenStream::new(), TokenStream::new())
        };
        code_spec_arms.push(quote!(#pat => #code_spec));
        level_spec_arms.push(quote!(#pat => #level_spec));
        let part = quote!(<#ident as errlanes::RejectionMetadata<#id>>::CODES);
        code_parts.push(part);
        code_match_arms.push(quote!(#pat => #code));
        level_match_arms.push(quote!(#pat => #level));
        metadata.extend(quote! {
            impl errlanes::RejectionMetadata<#id> for #ident {
                type Fields<'a> = (#(&'a #types,)*);
                const CODES: &'static [errlanes::CodeInfo] = #variant_codes;
                #field_code_contract
                #[allow(unused_variables, unused_assignments)]
                fn field_code(fields: <Self as errlanes::RejectionMetadata<#id>>::Fields<'_>) -> #code_ident {
                    let (#(#fields,)*) = fields;
                    #code
                }
                #field_level_contract
                #[allow(unused_variables, unused_assignments)]
                fn field_level(fields: <Self as errlanes::RejectionMetadata<#id>>::Fields<'_>) -> errlanes::Level {
                    let (#(#fields,)*) = fields;
                    #level
                }
            }
        });
    }

    // A rejection without variants (a repo whose writes can reject on nothing)
    // matches the place itself: `match self {}` on a reference is not
    // exhaustive, `match *self {}` on the uninhabited type is.
    let scrutinee = if code_match_arms.is_empty() {
        quote!(*self)
    } else {
        quote!(self)
    };
    // Private helper consts, named after the (unique-in-module) type.
    let parts_ident = quote::format_ident!("__errlanes_code_parts_{}", ident);
    let len_ident = quote::format_ident!("__errlanes_code_len_{}", ident);
    let creusot_model = if input.creusot {
        creusot_model(&code_ident)
    } else {
        TokenStream::new()
    };
    // A rejection without variants has nothing to state.
    let (code_contract, level_contract) = if input.creusot && !code_spec_arms.is_empty() {
        (
            quote! {
                #[cfg_attr(creusot, ::creusot_std::macros::ensures(
                    match #scrutinee { #(#code_spec_arms),* }
                ))]
            },
            quote! {
                #[cfg_attr(creusot, ::creusot_std::macros::ensures(
                    match #scrutinee { #(#level_spec_arms),* }
                ))]
            },
        )
    } else {
        (TokenStream::new(), TokenStream::new())
    };
    let code_derives = code_derives(input.creusot);
    let mut tokens = quote! {
        #creusot_model

        #code_derives
        pub enum #code_ident {
            #(#code_variants),*
        }
    };
    let mut untranslated = quote! {
        #[allow(non_upper_case_globals)]
        const #parts_ident: &[&[errlanes::CodeInfo]] = &[#(#code_parts),*];
        #[allow(non_upper_case_globals)]
        const #len_ident: usize = errlanes::__catalogue::catalogue_len(#parts_ident);

        impl errlanes::RejectionCode for #code_ident {
            const CODES: &'static [errlanes::CodeInfo] =
                &errlanes::__catalogue::catalogue::<#len_ident>(#parts_ident);
        }

        impl #code_ident {
            pub const ALL: &'static [&'static str] = &errlanes::__catalogue::codes_of::<#len_ident>(
                <#code_ident as errlanes::RejectionCode>::CODES,
            );
        }

        impl std::fmt::Display for #code_ident {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str((*self).into())
            }
        }

        impl From<#code_ident> for &'static str {
            fn from(code: #code_ident) -> &'static str {
                match code {
                    #(#into_str_arms),*
                }
            }
        }

        impl errlanes::Rejection for #ident {
            type Code = #code_ident;

            #code_contract
            #[allow(unused_variables, unused_assignments)]
            fn code(&self) -> #code_ident {
                match #scrutinee {
                    #(#code_match_arms),*
                }
            }

            #level_contract
            #[allow(unused_variables, unused_assignments)]
            fn level(&self) -> errlanes::Level {
                match #scrutinee {
                    #(#level_match_arms),*
                }
            }
        }
    };

    untranslated.extend(metadata);
    if !error_manual {
        // See the sibling call site above: `Rejection`'s own impl doesn't
        // infer generic bounds, so `emit`'s returned `extra` bounds have
        // nowhere to go here.
        let (display_tokens, _extra) =
            std_error::emit(ident, &ast.generics, DisplayDefault::Code, &display_units)
                .map_err(darling::Error::from)?;
        untranslated.extend(display_tokens);
    }
    tokens.extend(creusot_trusted(input.creusot, untranslated).map_err(darling::Error::from)?);
    tokens.extend(schema);
    tokens.extend(from_impls);
    Ok(tokens)
}

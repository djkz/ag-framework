use proc_macro::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use std::collections::{BTreeMap, BTreeSet};
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{Expr, Ident, Path, Token, Type, Visibility, braced, parenthesized};

mod kw {
    syn::custom_keyword!(guards);
    syn::custom_keyword!(asks);
    syn::custom_keyword!(via);
    syn::custom_keyword!(view);
    syn::custom_keyword!(on);
}

struct GuardSpec {
    name: Ident,
    row_ty: Type,
}

struct AsksSpec {
    target_row: Type,
    policy_fn: Path,
    args: Vec<Ident>,
}

enum LockOn {
    Id(Ident),
    Column { col: Ident, ty: Box<Type> },
}

struct ManyOn {
    col: Ident,
    ty: Type,
}

enum FieldOp {
    Lock {
        is_view: bool,
        rel: Ident,
        cmd_field: Ident,
        on: Option<LockOn>,
    },
    Under {
        is_view: bool,
        rel: Ident,
        fk_col: Ident,
        fk_ty: Box<Type>,
    },
    Many {
        is_view: bool,
        rel: Ident,
        param: Ident,
        body: Box<Expr>,
        on: Option<Box<ManyOn>>,
    },
}

struct FactField {
    name: Ident,
    step_name: Ident,
    row_ty: Type,
    op: FieldOp,
}

struct FactsInput {
    vis: Visibility,
    facts_name: Ident,
    cmd_ty: Ident,
    book_ty: Ident,
    macro_name: Ident,
    steps_name: Ident,
    guards: Option<Vec<GuardSpec>>,
    asks: Option<AsksSpec>,
    fields: Vec<FactField>,
}

fn pascal_step_name(field: &Ident) -> syn::Result<Ident> {
    let raw = field.to_string();
    let trimmed = raw.trim_start_matches('_');
    if trimmed.is_empty() {
        return Err(syn::Error::new_spanned(
            field,
            "fact field name must contain at least one non-underscore character",
        ));
    }
    let mut out = String::new();
    for part in trimmed.split('_').filter(|p| !p.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    Ok(Ident::new(&out, field.span()))
}

fn parse_rel(input: ParseStream) -> syn::Result<(bool, Ident)> {
    let is_view = input.peek(kw::view);
    if is_view {
        input.parse::<kw::view>()?;
    }
    let rel: Ident = input.parse()?;
    Ok((is_view, rel))
}

impl Parse for FactsInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let vis: Visibility = input.parse()?;
        let facts_name: Ident = input.parse()?;
        input.parse::<Token![for]>()?;
        let cmd_ty: Ident = input.parse()?;
        input.parse::<Token![in]>()?;
        let book_ty: Ident = input.parse()?;
        input.parse::<Token![=>]>()?;
        let macro_name: Ident = input.parse()?;
        let steps_parens;
        parenthesized!(steps_parens in input);
        let steps_name: Ident = steps_parens.parse()?;
        if !steps_parens.is_empty() {
            return Err(steps_parens.error("expected a single Steps enum identifier"));
        }

        let body;
        braced!(body in input);

        let mut guards: Option<Vec<GuardSpec>> = None;
        let mut asks: Option<AsksSpec> = None;
        let mut fields = Vec::new();
        let mut seen_fields = BTreeSet::new();
        let mut seen_steps = BTreeSet::new();

        while !body.is_empty() {
            if body.peek(kw::guards) {
                let kw_tok = body.parse::<kw::guards>()?;
                if guards.is_some() {
                    return Err(syn::Error::new_spanned(
                        kw_tok,
                        "duplicate `guards` block in c1::facts!",
                    ));
                }
                let inner;
                braced!(inner in body);
                let mut list = Vec::new();
                while !inner.is_empty() {
                    let name: Ident = inner.parse()?;
                    inner.parse::<Token![:]>()?;
                    let row_ty: Type = inner.parse()?;
                    list.push(GuardSpec { name, row_ty });
                    if inner.peek(Token![,]) {
                        inner.parse::<Token![,]>()?;
                    } else if !inner.is_empty() {
                        return Err(inner.error("expected `,` between guard declarations"));
                    }
                }
                if list.is_empty() {
                    return Err(syn::Error::new_spanned(
                        kw_tok,
                        "`guards { ... }` must declare at least one guard",
                    ));
                }
                guards = Some(list);
                continue;
            }

            if body.peek(kw::asks) {
                let kw_tok = body.parse::<kw::asks>()?;
                if asks.is_some() {
                    return Err(syn::Error::new_spanned(
                        kw_tok,
                        "duplicate `asks` clause in c1::facts!",
                    ));
                }
                let target_row: Type = body.parse()?;
                body.parse::<kw::via>()?;
                let policy_fn: Path = body.parse()?;
                let args_parens;
                parenthesized!(args_parens in body);
                let mut args = Vec::new();
                while !args_parens.is_empty() {
                    args.push(args_parens.parse::<Ident>()?);
                    if args_parens.peek(Token![,]) {
                        args_parens.parse::<Token![,]>()?;
                    } else if !args_parens.is_empty() {
                        return Err(args_parens.error("expected `,` between policy arguments"));
                    }
                }
                body.parse::<Token![;]>()?;
                asks = Some(AsksSpec {
                    target_row,
                    policy_fn,
                    args,
                });
                continue;
            }

            let name: Ident = body.parse()?;
            if !seen_fields.insert(name.to_string()) {
                return Err(syn::Error::new_spanned(
                    &name,
                    format!("duplicate fact field `{name}`"),
                ));
            }
            let step_name = pascal_step_name(&name)?;
            if !seen_steps.insert(step_name.to_string()) {
                return Err(syn::Error::new_spanned(
                    &name,
                    format!("fact field `{name}` collides with generated step `{step_name}`"),
                ));
            }
            body.parse::<Token![:]>()?;
            let row_ty: Type = body.parse()?;
            body.parse::<Token![=]>()?;
            let op_ident: Ident = body.parse()?;
            let op_args;
            parenthesized!(op_args in body);

            let op = match op_ident.to_string().as_str() {
                "lock" => {
                    let (is_view, rel) = parse_rel(&op_args)?;
                    op_args.parse::<Token![,]>()?;
                    let cmd_field: Ident = op_args.parse()?;
                    if !op_args.is_empty() {
                        return Err(op_args.error("unexpected tokens in lock(...)"));
                    }
                    let on = if body.peek(Token![.]) {
                        body.parse::<Token![.]>()?;
                        body.parse::<kw::on>()?;
                        let on_args;
                        parenthesized!(on_args in body);
                        let col: Ident = on_args.parse()?;
                        let parsed = if on_args.peek(Token![:]) {
                            on_args.parse::<Token![:]>()?;
                            let ty: Type = on_args.parse()?;
                            LockOn::Column {
                                col,
                                ty: Box::new(ty),
                            }
                        } else if col == "id" {
                            LockOn::Id(col)
                        } else {
                            return Err(syn::Error::new_spanned(
                                col,
                                "specify `.on(col: KeyType)` (or `.on(id)` for key-column ownership)",
                            ));
                        };
                        if !on_args.is_empty() {
                            return Err(on_args.error("unexpected tokens in .on(...)"));
                        }
                        Some(parsed)
                    } else {
                        None
                    };
                    FieldOp::Lock {
                        is_view,
                        rel,
                        cmd_field,
                        on,
                    }
                }
                "under" => {
                    let (is_view, rel) = parse_rel(&op_args)?;
                    op_args.parse::<Token![,]>()?;
                    let fk_col: Ident = op_args.parse()?;
                    op_args.parse::<Token![:]>()?;
                    let fk_ty: Type = op_args.parse()?;
                    if !op_args.is_empty() {
                        return Err(op_args.error("unexpected tokens in under(...)"));
                    }
                    if body.peek(Token![.]) {
                        let dot = body.parse::<Token![.]>()?;
                        return Err(syn::Error::new_spanned(
                            dot,
                            "`under(...)` already scopes by parent foreign key and does not accept `.on(...)`",
                        ));
                    }
                    FieldOp::Under {
                        is_view,
                        rel,
                        fk_col,
                        fk_ty: Box::new(fk_ty),
                    }
                }
                "many" => {
                    let (is_view, rel) = parse_rel(&op_args)?;
                    op_args.parse::<Token![,]>()?;
                    let selector: Expr = op_args.parse()?;
                    if !op_args.is_empty() {
                        return Err(op_args.error("unexpected tokens in many(...)"));
                    }
                    let (param, body_expr) = match selector {
                        Expr::Closure(closure) if closure.inputs.len() == 1 => {
                            let param = match &closure.inputs[0] {
                                syn::Pat::Ident(pat_ident) => pat_ident.ident.clone(),
                                other => {
                                    return Err(syn::Error::new_spanned(
                                        other,
                                        "many(...) selector parameter must be a simple identifier (e.g. `|c| ...`)",
                                    ));
                                }
                            };
                            (param, closure.body)
                        }
                        other => {
                            return Err(syn::Error::new_spanned(
                                other,
                                "many(...) requires a single-argument selector closure `|c| ...`",
                            ));
                        }
                    };
                    let on = if body.peek(Token![.]) {
                        body.parse::<Token![.]>()?;
                        body.parse::<kw::on>()?;
                        let on_args;
                        parenthesized!(on_args in body);
                        let col: Ident = on_args.parse()?;
                        if !on_args.peek(Token![:]) {
                            return Err(syn::Error::new_spanned(
                                col,
                                "many(...).on(...) requires an explicit owner key type: `.on(col: KeyType)`",
                            ));
                        }
                        on_args.parse::<Token![:]>()?;
                        let ty: Type = on_args.parse()?;
                        if !on_args.is_empty() {
                            return Err(on_args.error("unexpected tokens in .on(...)"));
                        }
                        Some(Box::new(ManyOn { col, ty }))
                    } else {
                        None
                    };
                    FieldOp::Many {
                        is_view,
                        rel,
                        param,
                        body: body_expr,
                        on,
                    }
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        op_ident,
                        format!(
                            "unsupported c1::facts! operator `{other}`; expected `lock`, `under`, or `many`"
                        ),
                    ));
                }
            };

            body.parse::<Token![;]>()?;
            fields.push(FactField {
                name,
                step_name,
                row_ty,
                op,
            });
        }

        if fields.is_empty() {
            return Err(syn::Error::new_spanned(
                &facts_name,
                "c1::facts! requires at least one fact field",
            ));
        }

        if let Some(asks_spec) = &asks {
            for arg in &asks_spec.args {
                if !seen_fields.contains(&arg.to_string()) {
                    return Err(syn::Error::new_spanned(
                        arg,
                        format!("`asks` references unknown fact field `{arg}`"),
                    ));
                }
            }
        }

        Ok(Self {
            vis,
            facts_name,
            cmd_ty,
            book_ty,
            macro_name,
            steps_name,
            guards,
            asks,
            fields,
        })
    }
}

pub fn expand(tokens: TokenStream) -> syn::Result<TokenStream> {
    let input: FactsInput = syn::parse(tokens)?;
    let FactsInput {
        vis,
        facts_name,
        cmd_ty,
        book_ty,
        macro_name,
        steps_name,
        guards,
        asks,
        fields,
    } = input;

    let mut struct_fields = Vec::with_capacity(fields.len());
    let mut helper_methods = Vec::new();
    let mut resident_fields = Vec::with_capacity(fields.len());
    let mut step_variants = Vec::with_capacity(fields.len());
    let mut load_stmts = Vec::with_capacity(fields.len());
    let mut field_names = Vec::with_capacity(fields.len());
    let mut field_is_option = BTreeMap::new();

    for field in &fields {
        let fname = &field.name;
        let step = &field.step_name;
        let row_ty = &field.row_ty;
        field_names.push(fname.clone());

        match &field.op {
            FieldOp::Lock {
                is_view,
                rel,
                cmd_field,
                on,
            } => {
                field_is_option.insert(fname.to_string(), true);
                struct_fields.push(quote! { pub #fname: ::core::option::Option<#row_ty> });
                let pg_rel = if *is_view {
                    format_ident!("read_{rel}", span = rel.span())
                } else {
                    rel.clone()
                };

                let resident_expr = match on {
                    Some(LockOn::Column { col, ty }) => {
                        let key_check = quote_spanned!(cmd_field.span() =>
                            let __key: <#row_ty as ::c1::Keyed>::Key = self.#cmd_field;
                        );
                        let owner_check = quote_spanned!(ty.span() =>
                            let __owner: #ty = self.#col;
                            let __row_owner: #ty = __row.#col;
                        );
                        quote! {
                            {
                                #key_check
                                book.#rel.get(__key).filter(|__row| {
                                    #owner_check
                                    __row_owner == __owner
                                }).cloned()
                            }
                        }
                    }
                    None | Some(LockOn::Id(_)) => {
                        let key_check = quote_spanned!(cmd_field.span() =>
                            let __key: <#row_ty as ::c1::Keyed>::Key = self.#cmd_field;
                        );
                        quote! {
                            {
                                #key_check
                                book.#rel.get(__key).cloned()
                            }
                        }
                    }
                };
                resident_fields.push(quote! { #fname: #resident_expr });

                match on {
                    None => {
                        let stmt = quote_spanned!(rel.span() =>
                            <db::#pg_rel as ::c1::pg::Column>::lock_as::<#row_ty>()
                        );
                        step_variants.push(quote! {
                            #step { id: <#row_ty as ::c1::Keyed>::Key } => #stmt
                        });
                        let key_pass = quote_spanned!(cmd_field.span() => id: self.#cmd_field);
                        load_stmts.push(quote! {
                            let #fname = __c1_probe.lock::<#row_ty>(#steps_name::#step { #key_pass }).await?;
                        });
                    }
                    Some(LockOn::Id(id_col)) => {
                        let stmt = quote_spanned!(id_col.span() =>
                            <db::#pg_rel as ::c1::pg::Column>::lock_as::<#row_ty>().on(db::#pg_rel::#id_col)
                        );
                        step_variants.push(quote! {
                            #step { id: <#row_ty as ::c1::Keyed>::Key } => #stmt
                        });
                        let key_pass = quote_spanned!(cmd_field.span() => id: self.#cmd_field);
                        load_stmts.push(quote! {
                            let #fname = __c1_probe.lock::<#row_ty>(#steps_name::#step { #key_pass }).await?;
                        });
                    }
                    Some(LockOn::Column { col, ty }) => {
                        let stmt = quote_spanned!(col.span() =>
                            <db::#pg_rel as ::c1::pg::Column>::lock_as::<#row_ty>().on(db::#pg_rel::#col)
                        );
                        step_variants.push(quote! {
                            #step { #col: #ty, id: <#row_ty as ::c1::Keyed>::Key } => #stmt
                        });
                        let key_pass = quote_spanned!(cmd_field.span() => id: self.#cmd_field);
                        let owner_pass = quote_spanned!(col.span() => #col: self.#col);
                        load_stmts.push(quote! {
                            let #fname = __c1_probe.lock::<#row_ty>(#steps_name::#step {
                                #owner_pass,
                                #key_pass,
                            }).await?;
                        });
                    }
                }
            }

            FieldOp::Under {
                is_view,
                rel,
                fk_col,
                fk_ty,
            } => {
                field_is_option.insert(fname.to_string(), false);
                struct_fields.push(quote! { pub #fname: ::std::vec::Vec<#row_ty> });
                let pg_rel = if *is_view {
                    format_ident!("read_{rel}", span = rel.span())
                } else {
                    rel.clone()
                };

                let fk_bind = quote_spanned!(fk_ty.span() =>
                    let __fk: #fk_ty = self.#fk_col;
                );
                let row_fk_check = quote_spanned!(fk_ty.span() =>
                    let __row_fk: #fk_ty = __row.#fk_col;
                    __row_fk == __fk
                );
                resident_fields.push(quote! {
                    #fname: {
                        #fk_bind
                        let mut __rows: ::std::vec::Vec<#row_ty> = book.#rel
                            .iter()
                            .filter(|__row| { #row_fk_check })
                            .cloned()
                            .collect();
                        __rows.sort_by_key(|__row| ::c1::Keyed::key(__row));
                        __rows
                    }
                });

                let stmt = quote_spanned!(fk_col.span() =>
                    <db::#pg_rel as ::c1::pg::Column>::lock_under_as::<#row_ty>(db::#pg_rel::#fk_col)
                );
                step_variants.push(quote! {
                    #step { #fk_col: #fk_ty } => #stmt
                });
                let fk_pass = quote_spanned!(fk_col.span() => #fk_col: self.#fk_col);
                load_stmts.push(quote! {
                    let #fname = __c1_probe.lock_under::<#row_ty>(#steps_name::#step { #fk_pass }).await?;
                });
            }

            FieldOp::Many {
                is_view,
                rel,
                param,
                body,
                on,
            } => {
                field_is_option.insert(fname.to_string(), false);
                struct_fields.push(quote! { pub #fname: ::std::vec::Vec<#row_ty> });
                let pg_rel = if *is_view {
                    format_ident!("read_{rel}", span = rel.span())
                } else {
                    rel.clone()
                };
                let helper_fn = format_ident!("__c1_facts_{}_{}", macro_name, fname);
                let collect_call = quote_spanned!(body.span() =>
                    __c1_collect_ids::<<#row_ty as ::c1::Keyed>::Key>(#body)
                );
                helper_methods.push(quote! {
                    #[doc(hidden)]
                    pub fn #helper_fn(&self) -> ::std::vec::Vec<<#row_ty as ::c1::Keyed>::Key> {
                        fn __c1_collect_ids<K: ::core::cmp::Ord>(
                            iter: impl ::core::iter::IntoIterator<Item = K>,
                        ) -> ::std::vec::Vec<K> {
                            let mut set = ::std::collections::BTreeSet::new();
                            set.extend(iter);
                            set.into_iter().collect()
                        }
                        let #param = self;
                        #collect_call
                    }
                });

                let owner_filter = on.as_deref().map(|ManyOn { col, ty }| {
                    quote_spanned!(ty.span() =>
                        let __owner: #ty = self.#col;
                        let __row_owner: #ty = __row.#col;
                        if __row_owner != __owner {
                            continue;
                        }
                    )
                });
                resident_fields.push(quote! {
                    #fname: {
                        let __ids = self.#helper_fn();
                        let mut __rows = ::std::vec::Vec::with_capacity(__ids.len());
                        for __id in __ids {
                            if let ::core::option::Option::Some(__row) = book.#rel.get(__id) {
                                #owner_filter
                                __rows.push(__row.clone());
                            }
                        }
                        __rows
                    }
                });

                match on.as_deref() {
                    None => {
                        let stmt = quote_spanned!(rel.span() =>
                            <db::#pg_rel as ::c1::pg::Column>::lock_many_as::<#row_ty>()
                        );
                        step_variants.push(quote! {
                            #step { ids: ::std::vec::Vec<<#row_ty as ::c1::Keyed>::Key> } => #stmt
                        });
                        load_stmts.push(quote! {
                            let #fname = {
                                let __ids = self.#helper_fn();
                                if __ids.is_empty() {
                                    ::std::vec::Vec::new()
                                } else {
                                    __c1_probe.lock_many::<#row_ty>(#steps_name::#step { ids: __ids }).await?
                                }
                            };
                        });
                    }
                    Some(ManyOn { col, ty }) => {
                        let stmt = quote_spanned!(col.span() =>
                            <db::#pg_rel as ::c1::pg::Column>::lock_many_as::<#row_ty>().on(db::#pg_rel::#col)
                        );
                        step_variants.push(quote! {
                            #step { #col: #ty, ids: ::std::vec::Vec<<#row_ty as ::c1::Keyed>::Key> } => #stmt
                        });
                        let owner_pass = quote_spanned!(col.span() => #col: self.#col);
                        load_stmts.push(quote! {
                            let #fname = {
                                let __ids = self.#helper_fn();
                                if __ids.is_empty() {
                                    ::std::vec::Vec::new()
                                } else {
                                    __c1_probe.lock_many::<#row_ty>(#steps_name::#step {
                                        #owner_pass,
                                        ids: __ids,
                                    }).await?
                                }
                            };
                        });
                    }
                }
            }
        }
    }

    let helper_impl = (!helper_methods.is_empty()).then(|| {
        quote! {
            impl #cmd_ty {
                #(#helper_methods)*
            }
        }
    });

    let asks_impl = asks.map(
        |AsksSpec {
             target_row,
             policy_fn,
             args,
         }| {
            let arg_exprs = args.iter().map(|arg| {
                if *field_is_option.get(&arg.to_string()).unwrap_or(&false) {
                    quote_spanned!(arg.span() => self.#arg.as_ref())
                } else {
                    quote_spanned!(arg.span() => self.#arg.as_slice())
                }
            });
            quote! {
                impl ::c1::Asks<#book_ty, #target_row> for #facts_name {
                    fn may(
                        &self,
                        under: &<#target_row as ::c1::Steps<#book_ty>>::Under,
                        step: <#target_row as ::c1::Keyed>::Step,
                    ) -> ::core::result::Result<(), <#book_ty as ::c1::Resource>::Refusal> {
                        #policy_fn(#(#arg_exprs,)* under, step)
                    }
                }
            }
        },
    );

    let guards_clause = guards.map(|list| {
        let entries = list.into_iter().map(|GuardSpec { name, row_ty }| {
            quote! { #name: #row_ty }
        });
        quote! { @guards #book_ty { #(#entries),* } }
    });

    let probe_count = fields.len();

    Ok(quote! {
        #vis struct #facts_name {
            #(#struct_fields,)*
        }

        #helper_impl

        #asks_impl

        impl ::c1::Inputs<#book_ty> for #cmd_ty {
            type Facts = #facts_name;
            fn resident(&self, book: &#book_ty) -> #facts_name {
                #facts_name {
                    #(#resident_fields,)*
                }
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        #[allow(unused_macros)]
        macro_rules! #macro_name {
            ($($tail:tt)*) => {
                ::c1::statements! {
                    pub enum #steps_name {
                        @inputs #facts_name
                        #guards_clause
                        @generated_probes #probe_count
                        #(#step_variants,)*
                        $($tail)*
                    }
                }
                impl ::c1::pg::Load<#book_ty> for #cmd_ty {
                    async fn load(
                        &self,
                        __c1_probe: &mut ::c1::pg::Probe<'_, '_, #book_ty, Self::Change>,
                    ) -> ::core::result::Result<Self::Facts, ::c1::pg::Error> {
                        #(#load_stmts)*
                        ::core::result::Result::Ok(#facts_name {
                            #(#field_names,)*
                        })
                    }
                }
            };
        }

        #[cfg(not(target_arch = "wasm32"))]
        #[allow(unused_imports)]
        pub(crate) use #macro_name;
    }
    .into())
}

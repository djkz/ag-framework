//! Bind one-key command variants to that key type. Policy and guards stay explicit.
use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, Type, parse_macro_input};

/// Opt in to a typed, ordered row index by the existing id field.
#[proc_macro_derive(Keyed, attributes(calculation, may_be_absent, steps))]
pub fn keyed(tokens: TokenStream) -> TokenStream {
    let input = parse_macro_input!(tokens as DeriveInput);
    let name = input.ident;
    if let Data::Struct(data) = input.data
        && let Some(id) = data
            .fields
            .iter()
            .find(|f| f.ident.as_ref().is_some_and(|i| i == "id"))
    {
        let ty = &id.ty;
        let columns = data.fields.iter().map(|f| {
            let name = &f.ident;
            let ty = &f.ty;
            quote!((stringify!(#name),::c1::pg::Brand::of::<#ty>(),::c1::pg::cannot_read::<#ty>))
        });
        // An installation may leave this column out of its read view.
        let defaulted = data
            .fields
            .iter()
            .filter(|f| f.attrs.iter().any(|a| a.path().is_ident("may_be_absent")))
            .map(|f| &f.ident);
        let mine = data
            .fields
            .iter()
            .any(|f| f.ident.as_ref().is_some_and(|i| i == "mine"))
            .then(|| {
                quote!(
                    fn mine(&self) -> bool {
                        self.mine
                    }
                )
            });
        let owner = data
            .fields
            .iter()
            .find(|f| f.ident.as_ref().is_some_and(|i| i == "owner_id"))
            .map(|f| {
                let is_option = matches!(
                    &f.ty,
                    Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Option")
                );
                if is_option {
                    quote!(
                        fn owner(&self) -> ::std::option::Option<::uuid::Uuid> {
                            self.owner_id.map(::uuid::Uuid::from)
                        }
                    )
                } else {
                    quote!(
                        fn owner(&self) -> ::std::option::Option<::uuid::Uuid> {
                            ::std::option::Option::Some(::uuid::Uuid::from(self.owner_id))
                        }
                    )
                }
            });
        let (step, step_graph) = match input.attrs.iter().find(|a| a.path().is_ident("steps")) {
            Some(a) => match a.parse_args::<syn::Type>() {
                Ok(step) => (
                    quote!(#step),
                    quote! {
                        #[cfg(not(target_arch="wasm32"))]
                        fn step_graph() -> Option<::c1::pg::StepGraph> {
                            Some(::c1::pg::StepGraph::of::<Self>())
                        }
                    },
                ),
                Err(e) => return e.into_compile_error().into(),
            },
            None => (quote!(()), quote!()),
        };
        let mut methods = vec![];
        let mut rules = vec![];
        for attribute in input
            .attrs
            .iter()
            .filter(|a| a.path().is_ident("calculation"))
        {
            let rule = match attribute.parse_args::<Scalar>() {
                Ok(rule) => rule,
                Err(e) => return e.into_compile_error().into(),
            };
            let Scalar {
                method,
                left,
                right,
                remaining,
            } = rule;
            let args = quote!(name: stringify!(#method));
            if remaining {
                methods.push(quote! {
                    pub fn #method(&self) -> u32 {
                        let (total, used): (u32, u32) = (self.#left, self.#right);
                        total.saturating_sub(used)
                    }
                });
                rules.push(quote!(::c1::Calculation::Remaining {
                    #args, units: stringify!(#left), used: stringify!(#right)
                }));
            } else {
                methods.push(quote!(pub fn #method(&self) -> bool { self.#left && self.#right }));
                rules.push(quote!(::c1::Calculation::Both {
                    #args, left: stringify!(#left), right: stringify!(#right)
                }));
            }
        }
        return quote! {
            impl ::c1::Keyed for #name {
                const CALCULATIONS: &'static [::c1::Calculation] = &[#(#rules),*];
                type Key = #ty;
                type Step = #step;
                #step_graph
                #[cfg(not(target_arch="wasm32"))]
                fn fields() -> Vec<::c1::pg::RowField> { vec![#(#columns),*] }
                #[cfg(not(target_arch="wasm32"))]
                fn may_be_absent() -> &'static [&'static str] { &[#(stringify!(#defaulted)),*] }
                fn key(&self) -> Self::Key { self.id }
                #mine
                #owner
            }
            impl #name { #(#methods)* }
        }
        .into();
    }
    syn::Error::new_spanned(name, "Keyed requires a struct with an id field")
        .into_compile_error()
        .into()
}

mod actions;
fn has_serde_untagged(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        if !a.path().is_ident("serde") {
            return false;
        }
        let mut untagged = false;
        let _ = a.parse_nested_meta(|meta| {
            if meta.path.is_ident("untagged") {
                untagged = true;
            }
            Ok(())
        });
        untagged
    })
}

#[proc_macro_derive(Actions, attributes(actions, edit, form, flatten, tool))]
pub fn actions(tokens: TokenStream) -> TokenStream {
    let input = parse_macro_input!(tokens as DeriveInput);
    let actions_attr = match input.attrs.iter().find(|a| a.path().is_ident("actions")) {
        Some(attr) => match attr.parse_args::<actions::ActionsAttr>() {
            Ok(parsed) => Some(parsed),
            Err(e) => return e.into_compile_error().into(),
        },
        None => None,
    };
    let into = actions_attr.as_ref().and_then(|a| a.into.clone());
    let name = input.ident.clone();
    let Data::Enum(data) = input.data.clone() else {
        return syn::Error::new_spanned(name, "Actions requires a command enum")
            .into_compile_error()
            .into();
    };
    for v in &data.variants {
        if v.attrs.iter().any(|a| a.path().is_ident("flatten")) && !has_serde_untagged(&v.attrs) {
            return syn::Error::new_spanned(
                &v.ident,
                "#[flatten] requires #[serde(untagged)] so wire JSON stays flat",
            )
            .into_compile_error()
            .into();
        }
    }
    let dispatch = if let Some(model) = actions_attr.as_ref().and_then(|a| a.model.clone()) {
        match actions::expand(input, model, into.clone()) {
            Ok(tokens) => tokens,
            Err(e) => return e.into_compile_error().into(),
        }
    } else {
        TokenStream::new()
    };
    let mut groups: Vec<(Type, Vec<syn::Ident>)> = vec![];
    let mut plain_names = Vec::new();
    let mut name_parts = Vec::new();
    let mut flatten_impls = Vec::new();
    let mut tools = Vec::new();
    let mut has_flatten = false;
    for v in data.variants {
        let ident = v.ident;
        let is_flatten = v.attrs.iter().any(|a| a.path().is_ident("flatten"));
        if is_flatten {
            let ty = match v.fields {
                Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                    fields.unnamed[0].ty.clone()
                }
                _ => {
                    return syn::Error::new_spanned(
                        ident,
                        "#[flatten] requires a single sub-command enum",
                    )
                    .into_compile_error()
                    .into();
                }
            };
            has_flatten = true;
            name_parts.push(quote!(names.extend(<#ty as ::c1::Actions>::names());));
            flatten_impls.push(quote! {
                impl ::std::convert::From<#ty> for #name {
                    fn from(v: #ty) -> Self { Self::#ident(v) }
                }
                impl ::c1::Flatten<#ty> for #name {
                    fn sub_mut(&mut self) -> ::std::option::Option<&mut #ty> {
                        #[allow(unreachable_patterns)]
                        match self {
                            Self::#ident(v) => ::std::option::Option::Some(v),
                            _ => ::std::option::Option::None,
                        }
                    }
                }
            });
            continue;
        }
        for attr in v.attrs.iter().filter(|a| a.path().is_ident("tool")) {
            let description = match attr.parse_args::<syn::LitStr>() {
                Ok(d) => d,
                Err(e) => return e.into_compile_error().into(),
            };
            let tool = heck::AsSnakeCase(ident.to_string()).to_string();
            tools.push(if matches!(v.fields, Fields::Unit) {
                quote! { ::c1::pg::Tool::unit(#tool, #description, Self::#ident) }
            } else {
                quote! { ::c1::pg::Tool::new(#tool, #description, Self::#ident) }
            });
        }
        plain_names.push(ident.clone());
        name_parts.push(quote!(names.push(stringify!(#ident));));
        let ty = match v.fields {
            Fields::Unit => continue,
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => fields.unnamed[0].ty.clone(),
            _ => {
                return syn::Error::new_spanned(ident, "Use one typed key for a bound action")
                    .into_compile_error()
                    .into();
            }
        };
        if let Some((_, commands)) = groups.iter_mut().find(|(key, _)| key == &ty) {
            commands.push(ident)
        } else {
            groups.push((ty, vec![ident]))
        }
    }
    let exposed = (!tools.is_empty()).then(|| {
        quote! {
            #[cfg(not(target_arch="wasm32"))]
            fn tools() -> Vec<::c1::pg::Tool<Self>> {
                vec![#(#tools),*]
            }
        }
    });
    let bindings = groups.into_iter().map(|(ty, commands)| {
        let forwarded = into.as_ref().map(|target| {
            quote! {
                impl ::c1::ActionsFor<#ty> for #target {
                    fn bind(key: #ty) -> ::std::vec::Vec<Self> {
                        <#name as ::c1::ActionsFor<#ty>>::bind(key)
                            .into_iter()
                            .map(::std::convert::From::from)
                            .collect()
                    }
                }
            }
        });
        quote! {
            impl ::c1::ActionsFor<#ty> for #name {
                fn bind(key: #ty) -> ::std::vec::Vec<Self> { vec![#( Self::#commands(key) ),*] }
            }
            #forwarded
        }
    });
    let actions_impl = if has_flatten {
        quote! {
            impl ::c1::Actions for #name {
                #exposed
                fn names() -> ::std::vec::Vec<&'static str> {
                    let mut names = ::std::vec::Vec::new();
                    #(#name_parts)*
                    names
                }
            }
        }
    } else {
        quote! {
            impl ::c1::Actions for #name {
                #exposed
                const NAMES: &'static [&'static str] = &[#(stringify!(#plain_names)),*];
            }
        }
    };
    let mut expanded: TokenStream = quote! {
        #actions_impl
        #(#flatten_impls)*
        #(#bindings)*
    }
    .into();
    expanded.extend(dispatch);
    expanded
}

/// Bind only fields declared as Rows<T>. Scalar edits always replace the snapshot.
#[proc_macro_derive(
    Replicated,
    attributes(reads, list, preview, requires, detail, target_count)
)]
pub fn replicated(tokens: TokenStream) -> TokenStream {
    let input = parse_macro_input!(tokens as DeriveInput);
    let name = &input.ident;
    let Data::Struct(data) = &input.data else {
        return syn::Error::new_spanned(name, "Expected a record struct")
            .into_compile_error()
            .into();
    };
    let mut scalars = vec![];
    let mut fields = vec![];
    let mut types = vec![];
    for field in &data.fields {
        let Some(id) = &field.ident else { continue };
        let last = match &field.ty {
            Type::Path(t) => t.path.segments.last(),
            _ => None,
        };
        let Some(last) = last.filter(|x| x.ident == "Rows") else {
            scalars.push(id);
            continue;
        };
        if let syn::PathArguments::AngleBracketed(args) = &last.arguments
            && let Some(syn::GenericArgument::Type(row)) = args.args.first()
        {
            fields.push(id);
            types.push(row);
        }
    }
    let mut counts = vec![];
    let mut checks = vec![];
    for attr in input
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("target_count"))
    {
        let Count {
            into,
            field,
            source,
            key,
            filter,
            scope,
        } = match attr.parse_args() {
            Ok(count) => count,
            Err(e) => return e.into_compile_error().into(),
        };
        checks.push(quote! {
            self.#into.check_count(&self.#source, |row| row.#key, |row| row.#filter, |parent| parent.#field)?;
        });
        counts.push(quote! {
            ::c1::TargetCount {
                into: stringify!(#into), field: stringify!(#field),
                source: stringify!(#source), key: stringify!(#key),
                filter: stringify!(#filter), scope: stringify!(#scope)
            }
        });
    }
    let mut expanded = match store::reads(&input, &fields) {
        Ok(plan) => plan,
        Err(e) => return e.into_compile_error().into(),
    };
    let replica: TokenStream = quote! {
        #(impl ::c1::HasRows<#types> for #name {
            const RELATION: &'static str = stringify!(#fields);
            fn locate(&self, key: <#types as ::c1::Keyed>::Key) -> Option<(usize, &#types)> {
                self.#fields.locate(key)
            }
            fn put(&mut self, row: #types) -> Option<()> { self.#fields.put(row) }
        })*
        impl ::c1::Replicated for #name {
            #[cfg(not(target_arch="wasm32"))]
            fn row_types() -> Vec<::c1::pg::RowTypes> {
                vec![#(::c1::pg::RowTypes::of::<#types>(stringify!(#fields))),*]
            }
            const CALCULATIONS: &'static [(&'static str,&'static [::c1::Calculation])] =
                &[#((stringify!(#fields), <#types as ::c1::Keyed>::CALCULATIONS)),*];
            const COUNTS: &'static [::c1::TargetCount] = &[#(#counts),*];
            const ROWS:&'static [&'static str]=&[#(stringify!(#fields)),*];
            fn check_counts(&self) -> Result<(), &'static str> {
                #(#checks)*
                Ok(())
            }
            #[cfg(not(target_arch="wasm32"))]
            fn replace_rows(&mut self, relation:&str, rows: ::serde_json::Value) -> Result<(),String> {
                match relation {
                    #(stringify!(#fields) => self.#fields = ::serde_json::from_value(rows).map_err(|e|e.to_string())?,)*
                    _ => return Err("Unknown refresh relation".into()),
                }
                Ok(())
            }
            #[cfg(not(target_arch="wasm32"))]
            fn typed(relation:&str, row: ::serde_json::Value) -> Result<::serde_json::Value,String> {
                match relation {
                    #(stringify!(#fields) => ::serde_json::from_value::<#types>(row).and_then(::serde_json::to_value).map_err(|e|e.to_string()),)*
                    _ => Err("Unknown refresh relation".into()),
                }
            }
            #[cfg(not(target_arch="wasm32"))]
            fn changes(&self, next:&Self, target:Option<::uuid::Uuid>, edits:&mut Vec<::c1::RowEdit>)->Option<()> {
                #(if self.#scalars!=next.#scalars{return None})*
                #(self.#fields.diff(&next.#fields,target,stringify!(#fields),edits)?;)*
                Some(())
            }
            #[cfg(not(target_arch="wasm32"))]
            fn position(&self, relation:&str, key: ::uuid::Uuid)->Option<usize> {
                match relation {
                    #(stringify!(#fields) => self.#fields.position(key),)*
                    _ => None,
                }
            }
            fn apply_rows(&mut self,edit: ::c1::RowEdit)->Option<()> {
                match edit.relation.as_str(){
                    #(stringify!(#fields)=>edit.update(&mut self.#fields),)*
                    _=>None
                }
            }
        }
    }
    .into();
    expanded.extend(replica);
    expanded
}

mod edits;
mod facts;
mod form;
mod store;

/// Generate paired RAM (`Inputs`) and native PG (`statements!` + `Load`) fact selectors
/// from one ordered declaration. Keeps admission policies and writes explicit.
#[proc_macro]
pub fn facts(tokens: TokenStream) -> TokenStream {
    facts::expand(tokens).unwrap_or_else(|e| e.into_compile_error().into())
}
/// Give each marked column its own edit, conflict check and undo.
#[proc_macro_derive(Edits, attributes(edits, edit))]
pub fn edits(tokens: TokenStream) -> TokenStream {
    edits::expand(parse_macro_input!(tokens as DeriveInput))
        .unwrap_or_else(|e| e.into_compile_error().into())
}
#[proc_macro_derive(Editors)]
pub fn editors(tokens: TokenStream) -> TokenStream {
    form::editors(parse_macro_input!(tokens as DeriveInput))
        .unwrap_or_else(|e| e.into_compile_error().into())
}

#[proc_macro_derive(FormFields, attributes(field))]
pub fn form_fields(tokens: TokenStream) -> TokenStream {
    form::expand(parse_macro_input!(tokens as DeriveInput))
        .unwrap_or_else(|e| e.into_compile_error().into())
}

/// Match every checked field of a simple insert to its row at the returned key.
#[proc_macro_derive(Inserted, attributes(inserted))]
pub fn inserted(tokens: TokenStream) -> TokenStream {
    store::inserted(parse_macro_input!(tokens as DeriveInput))
        .unwrap_or_else(|e| e.into_compile_error().into())
}

#[proc_macro_derive(Versioned, attributes(versioned))]
pub fn versioned(tokens: TokenStream) -> TokenStream {
    store::versioned(parse_macro_input!(tokens as DeriveInput))
        .unwrap_or_else(|e| e.into_compile_error().into())
}

use syn::{
    Ident, Token,
    parse::{Parse, ParseStream},
};

struct Scalar {
    method: Ident,
    left: Ident,
    right: Ident,
    remaining: bool,
}
impl Parse for Scalar {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let method = input.parse()?;
        input.parse::<Token![=]>()?;
        let left = input.parse()?;
        let remaining = !input.peek(Token![&&]);
        let right = if remaining {
            input.parse::<Token![.]>()?;
            let op: Ident = input.parse()?;
            if op != "saturating_sub" {
                return Err(syn::Error::new_spanned(
                    op,
                    "use a.saturating_sub(b), a && b, or an ordinary Rust method",
                ));
            }
            let args;
            syn::parenthesized!(args in input);
            let rhs = args.parse()?;
            if !args.is_empty() {
                return Err(args.error("expected one field"));
            }
            rhs
        } else {
            input.parse::<Token![&&]>()?;
            input.parse()?
        };
        Ok(Self {
            method,
            left,
            right,
            remaining,
        })
    }
}
struct Count {
    into: Ident,
    field: Ident,
    source: Ident,
    key: Ident,
    filter: Ident,
    scope: Ident,
}
impl Parse for Count {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let into = input.parse()?;
        input.parse::<Token![.]>()?;
        let field = input.parse()?;
        input.parse::<Token![=]>()?;
        let source = input.parse()?;
        input.parse::<Token![.]>()?;
        let key = input.parse()?;
        input.parse::<Token![if]>()?;
        let filter = input.parse()?;
        input.parse::<Token![,]>()?;
        let scope: Ident = input.parse()?;
        if scope != "scope" {
            return Err(syn::Error::new_spanned(scope, "expected scope = column"));
        }
        input.parse::<Token![=]>()?;
        Ok(Self {
            into,
            field,
            source,
            key,
            filter,
            scope: input.parse()?,
        })
    }
}
/// Enumerate the actual unit variants. No separate list for the verifier.
#[proc_macro_derive(Finite)]
pub fn finite(tokens: TokenStream) -> TokenStream {
    let input = parse_macro_input!(tokens as DeriveInput);
    let name = input.ident;
    let Data::Enum(data) = input.data else {
        return syn::Error::new_spanned(name, "Finite expects an enum")
            .to_compile_error()
            .into();
    };
    let (params, args, bounds) = input.generics.split_for_impl();
    let mut variants = vec![];
    for v in data.variants {
        if !matches!(v.fields, Fields::Unit) {
            return syn::Error::new_spanned(v, "Keep payloads outside the finite phase")
                .to_compile_error()
                .into();
        }
        variants.push(v.ident);
    }
    quote! {
        impl #params ::c1::fsm::Finite for #name #args #bounds {
            const ALL: &'static [Self]=&[#(Self::#variants),*];
            fn name(self)->&'static str {match self{#(Self::#variants=>stringify!(#variants)),*}}
        }
    }
    .into()
}

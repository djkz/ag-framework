//! Bind one-key command variants to that key type. Policy and guards stay explicit.
use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, Type, parse_macro_input};

/// Opt in to a typed, ordered row index by the existing id field.
#[proc_macro_derive(Keyed, attributes(calculation))]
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
                fn key(&self) -> Self::Key { self.id }
            }
            impl #name { #(#methods)* }
        }
        .into();
    }
    syn::Error::new_spanned(name, "Keyed requires a struct with an id field")
        .into_compile_error()
        .into()
}

#[proc_macro_derive(Actions, attributes(tool))]
pub fn actions(tokens: TokenStream) -> TokenStream {
    let input = parse_macro_input!(tokens as DeriveInput);
    let name = input.ident;
    let Data::Enum(data) = input.data else {
        return syn::Error::new_spanned(name, "Actions requires a command enum")
            .into_compile_error()
            .into();
    };
    let mut groups: Vec<(Type, Vec<syn::Ident>)> = vec![];
    let mut names = Vec::new();
    let mut tools = Vec::new();
    for v in data.variants {
        for attr in v.attrs.iter().filter(|a| a.path().is_ident("tool")) {
            let description = match attr.parse_args::<syn::LitStr>() {
                Ok(d) => d,
                Err(e) => return e.into_compile_error().into(),
            };
            let variant = &v.ident;
            let tool = heck::AsSnakeCase(variant.to_string()).to_string();
            tools.push(if matches!(v.fields, Fields::Unit) {
                quote! { ::c1::pg::Tool::unit(#tool, #description, Self::#variant) }
            } else {
                quote! { ::c1::pg::Tool::new(#tool, #description, Self::#variant) }
            });
        }
        names.push(v.ident.clone());
        let ty = match v.fields {
            Fields::Unit => continue,
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => fields.unnamed[0].ty.clone(),
            _ => {
                return syn::Error::new_spanned(
                    v.ident,
                    "Use a unit variant or one payload like Claim(Ticket). Group multiple inputs in a struct",
                )
                    .into_compile_error()
                    .into();
            }
        };
        if let Some((_, commands)) = groups.iter_mut().find(|(key, _)| key == &ty) {
            commands.push(v.ident)
        } else {
            groups.push((ty, vec![v.ident]))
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
        quote! {
            impl ::c1::ActionsFor<#ty> for #name {
                fn bind(key: #ty)->Vec<Self> { vec![#( Self::#commands(key) ),*] }
            }
        }
    });
    quote! {
        impl ::c1::Actions for #name {
            #exposed
            const NAMES: &'static [&'static str]=&[#(stringify!(#names)),*];
        }
        #(#bindings)*
    }
    .into()
}

/// Bind only fields declared as `Rows<T>`. Scalar edits always replace the snapshot.
#[proc_macro_derive(Replicated, attributes(target_count))]
pub fn replicated(tokens: TokenStream) -> TokenStream {
    let input = parse_macro_input!(tokens as DeriveInput);
    let name = input.ident;
    let Data::Struct(data) = input.data else {
        return syn::Error::new_spanned(name, "Expected a record struct")
            .into_compile_error()
            .into();
    };
    let mut fields = vec![];
    let mut types = vec![];
    for field in &data.fields {
        let Some(id) = &field.ident else { continue };
        let Type::Path(path) = &field.ty else {
            continue;
        };
        let Some(last) = path.path.segments.last() else {
            continue;
        };
        if last.ident != "Rows" {
            continue;
        }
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

    quote! {
        impl ::c1::Replicated for #name {
            const CALCULATIONS: &'static [(&'static str,&'static [::c1::Calculation])] =
                &[#((stringify!(#fields), <#types as ::c1::Keyed>::CALCULATIONS)),*];
            const COUNTS: &'static [::c1::TargetCount] = &[#(#counts),*];
            const ROWS:&'static [&'static str]=&[#(stringify!(#fields)),*];
            fn check_counts(&self) -> Result<(), &'static str> {
                #(#checks)*
                Ok(())
            }
            fn apply_rows(&mut self,edit: ::c1::RowEdit)->Option<()> {
                match edit.relation.as_str(){
                    #(stringify!(#fields)=>edit.update(&mut self.#fields),)*
                    _=>None
                }
            }
        }
    }
    .into()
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

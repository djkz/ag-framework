use super::*;
use syn::{Ident, Token};

fn checked<'a>(
    input: &'a DeriveInput,
    kind: &str,
) -> syn::Result<(Type, Type, bool, Vec<&'a Ident>)> {
    let name = &input.ident;
    let attr = input
        .attrs
        .iter()
        .find(|a| a.path().is_ident(kind))
        .ok_or_else(|| syn::Error::new_spanned(name, format!("Expected #[{kind}(Book, Row)]")))?;
    let (book, row, retired) = attr.parse_args_with(|p: syn::parse::ParseStream| {
        let book = p.parse::<Type>()?;
        p.parse::<Token![,]>()?;
        let row = p.parse::<Type>()?;
        let retired = if kind == "versioned" && p.peek(Token![,]) {
            p.parse::<Token![,]>()?;
            let flag = p.parse::<Ident>()?;
            if flag != "retired" {
                return Err(syn::Error::new_spanned(flag, "Expected `retired`"));
            }
            true
        } else {
            false
        };
        Ok((book, row, retired))
    })?;
    if let Data::Struct(data) = &input.data
        && let Fields::Named(fields) = &data.fields
        && !fields.named.is_empty()
    {
        let fields = fields
            .named
            .iter()
            .filter_map(|f| f.ident.as_ref())
            .collect();
        return Ok((book, row, retired, fields));
    }
    Err(syn::Error::new_spanned(
        name,
        "Expected a nonempty checked change with named fields",
    ))
}

pub fn inserted(input: DeriveInput) -> syn::Result<TokenStream> {
    checked_effect(input, false)
}

pub fn versioned(input: DeriveInput) -> syn::Result<TokenStream> {
    checked_effect(input, true)
}

fn checked_effect(input: DeriveInput, versioned: bool) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let (book, row, retired, fields) =
        checked(&input, if versioned { "versioned" } else { "inserted" })?;
    let mut values = fields.clone();
    let kind = if versioned {
        values.retain(|&f| f != "id" && f != "version");
        if values.is_empty() || fields.len() != values.len() + 2 {
            return Err(syn::Error::new_spanned(
                name,
                "Include id, version: c1::RowVersion and at least one changed column",
            ));
        }
        if retired && !values.iter().any(|f| *f == "retired") {
            return Err(syn::Error::new_spanned(
                name,
                "#[versioned(..., retired)] requires a `retired: bool` field on the change struct",
            ));
        }
        quote!(Versioned)
    } else {
        quote!(Inserted)
    };
    let last = |ty: &Type, name: &str| match ty {
        Type::Path(p) => p.path.segments.last().is_some_and(|s| s.ident == name),
        _ => false,
    };
    let Data::Struct(data) = &input.data else {
        unreachable!()
    };
    let typed = |field: &Ident| {
        &data
            .fields
            .iter()
            .find(|f| f.ident.as_ref() == Some(field))
            .unwrap()
            .ty
    };
    // A checked column holds the plain value.
    let held: Vec<_> = values
        .iter()
        .map(|f| match last(typed(f), "Checked") {
            true => quote!((&*self.#f)),
            false => quote!((&self.#f)),
        })
        .collect();
    let compares = versioned && values.iter().all(|f| last(typed(f), "Checked"));
    let landed = values
        .iter()
        .zip(&held)
        .map(|(f, held)| match last(typed(f), "Checked") {
            true => quote!(self.#f.landed(&row.#f)),
            false => quote!(same(&row.#f, #held)),
        });
    let matches = quote!(#(#landed)&&*);
    let observe = if versioned {
        if retired {
            quote! {
                None if self.id == receipt && self.retired => ::c1::Observation::Applied,
                Some((_, row)) if self.id == receipt => ::c1::RowVersion::observe(self.version, row.version, #matches),
                _ => ::c1::Observation::Mismatch,
            }
        } else {
            quote! {
                Some((_, row)) if self.id == receipt => ::c1::RowVersion::observe(self.version, row.version, #matches),
                _ => ::c1::Observation::Mismatch,
            }
        }
    } else {
        quote! {
            None => ::c1::Observation::Waiting,
            Some((_, row)) if #matches => ::c1::Observation::Applied,
            Some(_) => ::c1::Observation::Mismatch,
        }
    };
    let predict = versioned.then(|| {
        quote! {
            fn predict(&self, book: &#book) -> Option<#book> {
                let (_, row) = <#book as ::c1::HasRows<#row>>::locate(book, self.id)?;
                let mut row = row.clone();
                row.version = self.version.next(row.version)?;
                #(row.#values = ::core::clone::Clone::clone(#held);)*
                let mut next = book.clone();
                <#book as ::c1::HasRows<#row>>::put(&mut next, row)?;
                Some(next)
            }
            fn writes(&self) -> Option<i32> { Some(self.version.written()) }
            fn wrote(&mut self, version: i32) { self.version = ::c1::RowVersion::before(version); }
            fn reached(&self, book: &#book, version: i32) -> bool {
                <#book as ::c1::HasRows<#row>>::locate(book, self.id)
                    .is_none_or(|(_, row)| row.version >= version)
            }
        }
    });
    Ok(quote! {
        impl ::c1::Effect<#book> for #name {
            type Row = #row;
            #[cfg(not(target_arch = "wasm32"))]
            const RECEIPT_CHECK: Option<::c1::pg::ReceiptCheck> =
                Some(::c1::pg::ReceiptCheck::#kind(&[#(stringify!(#values)),*]));
            const COMPARES: bool = #compares;

            fn observe(&self, book: &#book, receipt: <#row as ::c1::Keyed>::Key) -> ::c1::Observation {
                // Require one type per pair, even when PartialEq permits cross-type comparisons.
                #[allow(dead_code)]
                fn same<T: ::core::cmp::PartialEq>(actual: &T, expected: &T) -> bool {
                    actual == expected
                }
                match <#book as ::c1::HasRows<#row>>::locate(book, receipt) { #observe }
            }
            #predict
        }
        #[cfg(not(target_arch = "wasm32"))]
        impl #name {
            #[doc(hidden)]
            pub(crate) fn __c1_parameters() -> Vec<::c1::pg::Parameter> {
                ::c1::persist!(@fields #name { #(#fields),* })
            }
            #[doc(hidden)]
            pub(crate) fn __c1_pg_params(&self) -> Result<::std::collections::BTreeMap<&'static str, ::c1::pg::PgValue>, ::c1::pg::Error> {
                let mut params = ::std::collections::BTreeMap::new();
                #(params.insert(stringify!(#fields), ::c1::pg::Storage::to_pg(&self.#fields)?);)*
                Ok(params)
            }
        }
    }.into())
}

// Collect read declarations in the same pass that builds the replica index.
// Explicit list is intentional. Omitting a permission must never widen a read.
pub fn reads(input: &DeriveInput, rows: &[&Ident]) -> syn::Result<TokenStream> {
    let Data::Struct(data) = &input.data else {
        unreachable!()
    };
    let name = &input.ident;
    let enabled = input.attrs.iter().any(|a| a.path().is_ident("reads"));
    let mut plan = vec![];
    for field in &data.fields {
        let Some(id) = &field.ident else { continue };
        let mut attrs = field.attrs.iter().filter(|a| {
            ["list", "preview", "requires", "detail"]
                .iter()
                .any(|k| a.path().is_ident(k))
        });
        let Some(attr) = attrs.next() else {
            if enabled && rows.contains(&id) {
                return Err(syn::Error::new_spanned(
                    id,
                    "Declare #[list], #[preview(limit)] or #[requires(atom)]",
                ));
            }
            continue;
        };
        if !enabled
            || attrs.next().is_some()
            || rows.contains(&id) == attr.path().is_ident("detail")
        {
            return Err(syn::Error::new_spanned(
                attr,
                "Use #[reads] with one scope per Rows field and #[detail] only on a scalar",
            ));
        }
        let relation = quote!(::c1::pg::Relation);
        let item = if attr.path().is_ident("list") {
            attr.meta.require_path_only()?;
            quote!(#relation::List(stringify!(#id)))
        } else if attr.path().is_ident("detail") {
            let view = attr.parse_args::<syn::LitStr>()?;
            quote!(#relation::Detail(#view))
        } else {
            let kind = if attr.path().is_ident("preview") {
                quote!(Preview)
            } else {
                quote!(Granted)
            };
            let value = attr.parse_args::<syn::Expr>()?;
            quote!(#relation::#kind(stringify!(#id), #value))
        };
        plan.push(item);
    }
    if !enabled {
        return Ok(TokenStream::new());
    }
    Ok(quote! {
        #[cfg(not(target_arch = "wasm32"))]
        impl #name {
            pub const READS: &'static [::c1::pg::Relation<<Self as ::c1::Resource>::Atom>] = &[#(#plan),*];
        }
    }.into())
}

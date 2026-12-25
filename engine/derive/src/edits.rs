//! One line on a row makes a column editable by itself. The request carries the
//! value the user saw and the one they chose, and writes that column only.
//! Another column can move freely.
use super::*;
use syn::{Expr, Ident, LitStr, Path, Token};

struct Rule {
    book: Type,
    policy: Expr,
    stale: Expr,
}
impl syn::parse::Parse for Rule {
    fn parse(s: syn::parse::ParseStream) -> syn::Result<Self> {
        let named = |want: &str| -> syn::Result<Expr> {
            s.parse::<Token![,]>()?;
            let name = s.parse::<Ident>()?;
            if name != want {
                return Err(syn::Error::new_spanned(name, format!("Expected {want}")));
            }
            s.parse::<Token![=]>()?;
            s.parse()
        };
        Ok(Self {
            book: s.parse()?,
            policy: named("policy")?,
            stale: named("stale")?,
        })
    }
}

pub fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    let row = &input.ident;
    let attr = input
        .attrs
        .iter()
        .find(|a| a.path().is_ident("edits"))
        .ok_or_else(|| {
            syn::Error::new_spanned(row, "Expected #[edits(Book, policy = ..., stale = ...)]")
        })?;
    let Rule {
        book,
        policy,
        stale,
    } = attr.parse_args()?;
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(row, "Expected a row struct"));
    };
    let key = data
        .fields
        .iter()
        .find(|f| f.ident.as_ref().is_some_and(|i| i == "id"))
        .map(|f| &f.ty)
        .ok_or_else(|| syn::Error::new_spanned(row, "Expected an id"))?;
    // A note on the column also belongs to the functions generated from it.
    let mut notes = vec![];
    let (mut names, mut types, mut labels, mut variants, mut checks) =
        (vec![], vec![], vec![], vec![], vec![]);
    for field in &data.fields {
        let mut marks = field.attrs.iter().filter(|a| a.path().is_ident("edit"));
        let Some(attr) = marks.next() else {
            continue;
        };
        if let Some(again) = marks.next() {
            return Err(syn::Error::new_spanned(again, "One #[edit] per column"));
        }
        let (label, check) = attr.parse_args_with(|s: syn::parse::ParseStream| {
            let label = s.parse::<LitStr>()?;
            if s.is_empty() {
                return Ok((label, None));
            }
            s.parse::<Token![,]>()?;
            Ok((label, Some(s.parse::<Path>()?)))
        })?;
        let name = field.ident.as_ref().unwrap();
        let camel: String = name
            .to_string()
            .split('_')
            .filter(|w| !w.is_empty())
            .map(|w| w[..1].to_uppercase() + &w[1..])
            .collect();
        let variant = syn::parse_str::<Ident>(&camel)
            .map_err(|_| syn::Error::new_spanned(name, "An edited column needs a plain name"))?;
        names.push(name);
        types.push(&field.ty);
        labels.push(label);
        notes.push(field.attrs.iter().find(|a| a.path().is_ident("deprecated")));
        variants.push(variant);
        checks.push(check.map(|rule| quote!(#rule(now)?;)));
    }
    if names.is_empty() {
        return Err(syn::Error::new_spanned(
            row,
            "Mark a column with #[edit(\"Label\")]",
        ));
    }
    let edit = quote::format_ident!("{row}Edit");
    let set = quote::format_ident!("{row}Set");
    let change = quote::format_ident!("{row}Change");
    let openers = names
        .iter()
        .map(|n| quote::format_ident!("edit_{n}"))
        .collect::<Vec<_>>();
    Ok(quote! {
        #[cfg_attr(not(target_arch = "wasm32"), derive(::schemars::JsonSchema))]
        #[derive(Clone, PartialEq, Eq, ::serde::Serialize, ::serde::Deserialize)]
        #[serde(rename_all = "snake_case", deny_unknown_fields)]
        pub enum #edit { #(#variants {
            // A missing key is an unreadable request, even for a column that can be empty.
            #[serde(deserialize_with = "::serde::Deserialize::deserialize")]
            was: #types,
            #[serde(deserialize_with = "::serde::Deserialize::deserialize")]
            now: #types,
        }),* }

        #[cfg_attr(not(target_arch = "wasm32"), derive(::schemars::JsonSchema))]
        #[derive(Clone, PartialEq, Eq, ::serde::Serialize, ::serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct #set { pub(crate) id: #key, pub(crate) input: #edit }

        #[derive(::serde::Serialize)]
        #[serde(untagged)]
        pub enum #change { #(#variants { id: #key, version: ::c1::RowVersion, #names: ::c1::Checked<#types> }),* }
        impl #change {
            fn target(&self) -> (#key, ::c1::RowVersion) {
                match self { #(Self::#variants { id, version, .. } => (*id, *version)),* }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        impl #change {
            #[doc(hidden)]
            pub(crate) fn __c1_columns() -> Vec<(&'static str, Vec<::c1::pg::Parameter>)> {
                vec![#((stringify!(#variants), vec![
                    ::c1::pg::Parameter::of::<#key>("id"),
                    ::c1::pg::Parameter::of::<::c1::RowVersion>("version"),
                    ::c1::pg::Parameter::of::<::c1::Checked<#types>>(stringify!(#names)),
                ])),*]
            }
            #[doc(hidden)]
            pub(crate) fn __c1_column(&self) -> &'static str {
                match self { #(Self::#variants { .. } => stringify!(#variants)),* }
            }
            #[doc(hidden)]
            pub(crate) fn __c1_pg_params(&self) -> Result<::std::collections::BTreeMap<&'static str, ::c1::pg::PgValue>, ::c1::pg::Error> {
                let mut params = ::std::collections::BTreeMap::new();
                match self {
                    #(Self::#variants { id, version, #names } => {
                        params.insert("id", ::c1::pg::Storage::to_pg(id)?);
                        params.insert("version", ::c1::pg::Storage::to_pg(version)?);
                        params.insert(stringify!(#names), ::c1::pg::Storage::to_pg(#names)?);
                    }),*
                }
                Ok(params)
            }
        }
        impl ::c1::Effect<#book> for #change {
            type Row = #row;
            #[cfg(not(target_arch = "wasm32"))]
            const RECEIPT_CHECK: Option<::c1::pg::ReceiptCheck> =
                Some(::c1::pg::ReceiptCheck::Column(&[#(stringify!(#names)),*]));
            const COMPARES: bool = true;
            fn observe(&self, book: &#book, receipt: #key) -> ::c1::Observation {
                let (id, version) = self.target();
                match <#book as ::c1::HasRows<#row>>::locate(book, receipt) {
                    Some((_, row)) if id == receipt => version.observe(
                        row.version,
                        match self { #(Self::#variants { #names, .. } => row.#names == **#names),* },
                    ),
                    _ => ::c1::Observation::Mismatch,
                }
            }
            fn predict(&self, book: &#book) -> Option<#book> {
                let (id, version) = self.target();
                let (_, row) = <#book as ::c1::HasRows<#row>>::locate(book, id)?;
                let mut row = row.clone();
                row.version = version.next(row.version)?;
                match self { #(Self::#variants { #names, .. } => row.#names = ::core::clone::Clone::clone(&**#names)),* }
                let mut next = book.clone();
                <#book as ::c1::HasRows<#row>>::put(&mut next, row)?;
                Some(next)
            }
            fn writes(&self) -> Option<i32> { Some(self.target().1.written()) }
            fn wrote(&mut self, written: i32) {
                match self { #(Self::#variants { version, .. } => *version = ::c1::RowVersion::before(written)),* }
            }
            fn reached(&self, book: &#book, version: i32) -> bool {
                <#book as ::c1::HasRows<#row>>::locate(book, self.target().0)
                    .is_none_or(|(_, row)| row.version >= version)
            }
        }

        impl ::c1::Operation<#book> for #set {
            type Change = #change;
            fn bind(&self) -> ::c1::Action<'_, #book, #change> {
                let label = match &self.input { #(#edit::#variants { .. } => #labels),* };
                ::c1::Action::on_row::<#row>(self.id, label, #policy, |row| {
                    let (id, version) = (row.id, ::c1::RowVersion::of(row.version));
                    Ok(match &self.input {
                        #(#edit::#variants { was, now } => {
                            let #names = ::c1::Was(was.clone())
                                .then(&row.#names, now.clone())
                                .ok_or_else(|| <#book as ::c1::Resource>::Refusal::from(#stale))?;
                            #checks
                            #change::#variants { id, version, #names }
                        })*
                    })
                })
            }
            fn part(&self) -> &'static str {
                match &self.input { #(#edit::#variants { .. } => stringify!(#names)),* }
            }
            fn inverse(&self) -> Option<Self> {
                let input = match self.input.clone() {
                    #(#edit::#variants { was, now } => #edit::#variants { was: now, now: was }),*
                };
                Some(Self { id: self.id, input })
            }
            fn rebase(&self, book: &#book) -> Option<(Self, Self)> {
                let (_, row) = <#book as ::c1::HasRows<#row>>::locate(book, self.id)?;
                let over = |input| Self { id: self.id, input };
                Some(match &self.input { #(#edit::#variants { now, .. } => (
                    over(#edit::#variants { was: row.#names.clone(), now: row.#names.clone() }),
                    over(#edit::#variants { was: row.#names.clone(), now: now.clone() }),
                )),* })
            }
        }
        impl #row {
            #(#notes pub fn #openers(&self)
                -> ::c1::Value<<#book as ::c1::Resource>::Command, #edit, #types>
            {
                let input = #edit::#variants {
                    was: self.#names.clone(),
                    now: self.#names.clone(),
                };
                ::c1::Value::new(#labels, #set { id: self.id, input }.fields(), |edit| match edit {
                    #edit::#variants { now, .. } => Some(now),
                    #[allow(unreachable_patterns)]
                    _ => None,
                })
            })*
            /// Every editable column, for the page inspector.
            pub fn edits(&self)
                -> impl Iterator<Item = ::c1::Form<<#book as ::c1::Resource>::Command>>
            {
                [#(self.#openers().form()),*].into_iter()
            }
        }
    }
    .into())
}

//! Bind one-key command variants to that key type. Policy and guards stay explicit.
use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, Type, parse_macro_input};

#[proc_macro_derive(Actions)]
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
    for v in data.variants {
        names.push(v.ident.clone());
        let ty = match v.fields {
            Fields::Unit => continue,
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => fields.unnamed[0].ty.clone(),
            _ => {
                return syn::Error::new_spanned(v.ident, "Use one typed key for a bound action")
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
    let bindings = groups.into_iter().map(|(ty, commands)| {
        quote! {
            impl ::c1::ActionsFor<#ty> for #name {
                fn bind(key: #ty)->Vec<Self> { vec![#( Self::#commands(key) ),*] }
            }
        }
    });
    quote! {
        impl ::c1::Actions for #name {
            const NAMES: &'static [&'static str]=&[#(stringify!(#names)),*];
        }
        #(#bindings)*
    }
    .into()
}

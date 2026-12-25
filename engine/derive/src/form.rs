use super::*;
use syn::{LitStr, Token};

pub fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    let draft = input.ident;
    let Data::Struct(data) = input.data else {
        return Err(syn::Error::new_spanned(
            draft,
            "Expected a form input struct",
        ));
    };
    let mut members = vec![];
    let mut fields = vec![];
    for field in data.fields {
        let Some(name) = &field.ident else {
            return Err(syn::Error::new_spanned(field, "Use named fields"));
        };
        let attr = field
            .attrs
            .iter()
            .find(|a| a.path().is_ident("field"))
            .ok_or_else(|| {
                syn::Error::new_spanned(
                    name,
                    "Declare #[field(\"Label\")] or #[field(\"Label\", ValueType)]",
                )
            })?;
        let (label, value) = attr.parse_args_with(|p: syn::parse::ParseStream| {
            let label = p.parse::<LitStr>()?;
            let value = if p.is_empty() {
                syn::parse_quote!(String)
            } else {
                p.parse::<Token![,]>()?;
                p.parse::<Type>()?
            };
            Ok((label, value))
        })?;
        let member = quote::format_ident!("{}", name.to_string().to_uppercase());
        members.push(quote!{
            pub const #member: ::c1::form::Member<Self,#value> = ::c1::form::Member::new(
                ::c1::form::Property { name:stringify!(#name), label:#label, value:stringify!(#value) },
                |draft| Some(&mut draft.#name),
            );
        });
        fields.push(member);
    }
    Ok(quote! {
        impl #draft { #(#members)* }
        impl ::c1::form::FormFields for #draft {
            const PROPERTIES: &'static [::c1::form::Property] = &[#(Self::#fields.property),*];
            fn field(&mut self, name:&str)->Option<&mut String>{
                #(if name==Self::#fields.property.name {return (Self::#fields.select)(self)})*
                None
            }
        }
    }
    .into())
}

// An editor group doubles as a typed component input and a headless iterator.
pub fn editors(input: DeriveInput) -> syn::Result<TokenStream> {
    let name = input.ident;
    let Data::Struct(data) = input.data else {
        return Err(syn::Error::new_spanned(
            name,
            "Expected a named group of editors",
        ));
    };
    let mut values = vec![];
    let mut types = vec![];
    for f in data.fields {
        let Some(id) = &f.ident else {
            return Err(syn::Error::new_spanned(f, "Name each editor"));
        };
        if let Type::Path(p) = &f.ty
            && let Some(last) = p.path.segments.last()
            && last.ident == "Option"
            && let syn::PathArguments::AngleBracketed(args) = &last.arguments
            && let Some(syn::GenericArgument::Type(ty)) = args.args.first()
        {
            types.push(ty.clone());
            values.push(quote!(self.#id.map(Into::into)));
        } else {
            types.push(f.ty);
            values.push(quote!(Some(self.#id.into())));
        }
    }
    Ok(quote! {
        impl #name {
            pub fn into_forms<C>(self) -> impl Iterator<Item=::c1::Form<C>>
            where #(#types: Into<::c1::Form<C>>),*
            {
                [#(#values),*].into_iter().flatten()
            }
        }
    }
    .into())
}

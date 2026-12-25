//! Bind a command's input, typed change and observed row in the same arm.
use quote::quote;
use syn::{
    Data, DeriveInput, Fields, Ident, LitStr, Token, Type,
    parse::{Parse, ParseStream},
};

struct Form {
    field: Ident,
    draft: Type,
    members: bool,
}
impl Parse for Form {
    fn parse(s: ParseStream) -> syn::Result<Self> {
        let field = s.parse()?;
        s.parse::<Token![:]>()?;
        Ok(Self {
            field,
            draft: s.parse()?,
            members: if s.is_empty() {
                false
            } else {
                s.parse::<Token![,]>()?;
                let flag = s.parse::<Ident>()?;
                if flag != "fields" {
                    return Err(syn::Error::new_spanned(flag, "Expected fields"));
                }
                true
            },
        })
    }
}

struct Edit {
    field: Ident,
    codec: Type,
    label: LitStr,
}
impl Parse for Edit {
    fn parse(s: ParseStream) -> syn::Result<Self> {
        let field = s.parse()?;
        s.parse::<Token![:]>()?;
        let codec = s.parse()?;
        s.parse::<Token![,]>()?;
        Ok(Self {
            field,
            codec,
            label: s.parse()?,
        })
    }
}
pub fn expand(input: DeriveInput) -> syn::Result<proc_macro::TokenStream> {
    let name = input.ident;
    let attr = input
        .attrs
        .iter()
        .find(|a| a.path().is_ident("actions"))
        .unwrap();
    let model: Type = attr.parse_args()?;
    let Data::Enum(data) = input.data else {
        return Err(syn::Error::new_spanned(name, "Expected a command enum"));
    };
    let mut variants = Vec::new();
    let mut types = Vec::new();
    let mut fields = Vec::new();
    let mut drafts = Vec::new();
    let mut edits = Vec::new();
    let mut probes = Vec::new();
    let mut selectors = Vec::new();
    let data_len = data.variants.len();
    for v in data.variants {
        let variant = v.ident;
        let Fields::Unnamed(args) = v.fields else {
            return Err(syn::Error::new_spanned(variant, "Expected a typed command"));
        };
        if args.unnamed.len() != 1 {
            return Err(syn::Error::new_spanned(
                variant,
                "Expected one command payload",
            ));
        }
        let ty = args.unnamed[0].ty.clone();
        let mut input = None;
        for attr in v.attrs.iter().filter(|a| a.path().is_ident("edit")) {
            if input.is_some() {
                return Err(syn::Error::new_spanned(
                    attr,
                    "Use a structured form for multiple fields",
                ));
            }
            let Edit {
                field,
                codec,
                label,
            } = attr.parse_args()?;
            selectors.push(quote! {
                Self::#variant(v) if name == stringify!(#field) => Some(&mut v.#field),
            });
            input = Some(quote!(Some(::c1::Field::typed::<#codec>(stringify!(#field),#label))));
            probes.push(quote! {
                Self::#variant(v) => ::c1::input::probe::<#model,#ty,#codec>(
                    model,v,|v| &mut v.#field,|change| &change.#field
                ),
            });
            edits.push(quote! {
                impl ::c1::Editable<#name> for #ty {
                    type Value=#codec;
                    fn text(&self)->&str { &self.#field }
                    fn edit(self)->::c1::TextEdit<#name,#codec> {
                        // The text editor, validated change and resident row must agree.
                        type Checked = <#ty as ::c1::Operation<#model>>::Change;
                        type Row = <Checked as ::c1::Effect<#model>>::Row;
                        let _: fn(&Checked)->&#codec=|c|&c.#field;
                        let _: fn(&Row)->&#codec=|r|&r.#field;
                        ::c1::TextEdit::new(concat!(stringify!(#variant),".",stringify!(#field)),#label,#name::#variant(self),|command|match command{
                            #name::#variant(v)=>Some(&mut v.#field),_=>None
                        })
                    }
                }
            });
        }
        let mut draft = None;
        for attr in v.attrs.iter().filter(|a| a.path().is_ident("form")) {
            if input.is_some() || draft.is_some() {
                return Err(syn::Error::new_spanned(
                    attr,
                    "Choose one #[edit] or #[form] per action",
                ));
            }
            let Form {
                field,
                draft: value,
                members,
            } = attr.parse_args()?;
            let property = quote!(concat!(stringify!(#variant), ".", stringify!(#field)));
            let properties = if members {
                selectors.push(quote! {
                    Self::#variant(v) => ::c1::form::FormFields::field(&mut v.#field,name),
                });
                quote!(<#value as ::c1::form::FormFields>::PROPERTIES)
            } else {
                quote!(&[])
            };
            draft = Some(
                quote!(Some(::c1::DraftBinding {property:#property, value: ::std::any::type_name::<#value>(), fields:#properties})),
            );
            let otherwise = (data_len > 1).then(|| quote!(_ => None,));
            edits.push(quote! {
                impl #ty {
                    /// Expose only the declared draft to both renderer and inspector.
                    pub fn fields(self) -> ::c1::Fields<#name,#value> {
                        ::c1::Fields::bound::<#model>(#property,#name::#variant(self),|cmd| match cmd {
                            #name::#variant(v) => Some(&mut v.#field),
                            #otherwise
                        })
                    }
                }
            });
        }
        drafts.push(draft.unwrap_or(quote!(None)));
        fields.push(input.unwrap_or(quote!(None)));
        variants.push(variant);
        types.push(ty);
    }
    Ok(quote! {
        pub enum Change {
            #(#variants(<#types as ::c1::Operation<#model>>::Change)),*
        }
        impl ::c1::Dispatch<#model> for #name {
            fn action(&self)->::c1::Action<'_,#model>{
                match self {#(Self::#variants(value)=>
                    <#types as ::c1::Operation<#model>>::bind(value).map(Change::#variants)),*}
            }
            fn observe(change:&Change,model:&#model,receipt: ::uuid::Uuid)->::c1::Observation {
                match change {#(Change::#variants(c)=>
                    ::c1::Effect::observe(c,model,receipt.into())),*}
            }
            fn predict(change:&Change,model:&#model)->Option<#model> {
                match change {#(Change::#variants(c)=>::c1::Effect::predict(c,model)),*}
            }
            fn wrote(change: &mut Change, version: i32) {
                match change {#(Change::#variants(c)=>::c1::Effect::<#model>::wrote(c,version)),*}
            }
            fn writes(change:&Change)->Option<i32> {
                match change {#(Change::#variants(c)=>::c1::Effect::<#model>::writes(c)),*}
            }
            fn reached(change:&Change,model:&#model,version:i32)->bool {
                match change {#(Change::#variants(c)=>::c1::Effect::reached(c,model,version)),*}
            }
            fn part(&self)->&'static str {
                match self {#(Self::#variants(v)=>::c1::Operation::<#model>::part(v)),*}
            }
            fn record(&self)->Option<::uuid::Uuid> {
                match self {#(Self::#variants(v)=>::c1::Operation::<#model>::bind(v).record(
                    <#model as ::c1::HasRows<<<#types as ::c1::Operation<#model>>::Change as ::c1::Effect<#model>>::Row>>::RELATION
                )),*}
            }
            fn inverse(&self)->Option<Self> {
                match self {#(Self::#variants(v)=>::c1::Operation::<#model>::inverse(v).map(Self::#variants)),*}
            }
            fn rebase(&self,model:&#model)->Option<(Self,Self)> {
                match self {#(Self::#variants(v)=>::c1::Operation::<#model>::rebase(v,model)
                    .map(|(now,mine)|(Self::#variants(now),Self::#variants(mine)))),*}
            }
            fn name(&self)->&'static str {
                match self {#(Self::#variants(_)=>stringify!(#variants)),*}
            }
            fn compares(&self)->bool {
                match self {#(Self::#variants(_)=><<#types as ::c1::Operation<#model>>::Change as ::c1::Effect<#model>>::COMPARES),*}
            }
            fn submission(&self)->::c1::form::Submit {
                match self {#(Self::#variants(_)=><#types as ::c1::Operation<#model>>::SUBMIT),*}
            }
            #[cfg(not(target_arch="wasm32"))]
            async fn persist(change: Change, grant: ::c1::pg::Admission<'_,'_>)->Result<::c1::pg::Write<<#model as ::c1::Resource>::Refusal>,::c1::pg::Error>{
                match change{#(Change::#variants(c)=>
                    grant.apply::<#model,_>(c).await),*}
            }
            #[cfg(not(target_arch="wasm32"))]
            fn probe_input(&self, model: &#model) -> Result<Option<::c1::input::Evidence>, String> {
                match self { #(#probes)* _ => Ok(None) }
            }
            #[cfg(not(target_arch="wasm32"))]
            fn form_field(&mut self, name:&str) -> Option<&mut String> {
                let _=name;
                #[allow(unreachable_patterns)]
                match self { #(#selectors)* _ => None }
            }
            #[cfg(not(target_arch="wasm32"))]
            fn contracts()->Vec<::c1::Contract>{
                vec![#(::c1::Contract::of::<#model,#types>(stringify!(#variants),#fields,#drafts)),*]
            }
        }
        #(#edits)*
    }
    .into())
}

//! Bind a command's input, typed change and observed row in the same arm.
use quote::{format_ident, quote};
use syn::{
    Data, DeriveInput, Fields, Ident, LitStr, Token, Type,
    parse::{Parse, ParseStream},
};

pub(crate) struct ActionsAttr {
    pub model: Option<Type>,
    pub into: Option<Type>,
}
impl Parse for ActionsAttr {
    fn parse(s: ParseStream) -> syn::Result<Self> {
        let mut model = None;
        let mut into = None;
        if s.peek(Ident) && s.peek2(Token![=]) {
            let kw: Ident = s.parse()?;
            if kw != "into" {
                return Err(syn::Error::new_spanned(kw, "Expected `into = Target`"));
            }
            s.parse::<Token![=]>()?;
            into = Some(s.parse()?);
        } else {
            model = Some(s.parse()?);
            if s.peek(Token![,]) {
                s.parse::<Token![,]>()?;
                if !s.is_empty() {
                    let kw: Ident = s.parse()?;
                    if kw != "into" {
                        return Err(syn::Error::new_spanned(kw, "Expected `into = Target`"));
                    }
                    s.parse::<Token![=]>()?;
                    into = Some(s.parse()?);
                }
            }
        }
        if !s.is_empty() {
            return Err(s.error("Unexpected tokens in #[actions(...)]"));
        }
        Ok(Self { model, into })
    }
}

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
pub fn expand(
    input: DeriveInput,
    model: Type,
    into: Option<Type>,
) -> syn::Result<proc_macro::TokenStream> {
    let name = input.ident;
    let Data::Enum(data) = input.data else {
        return Err(syn::Error::new_spanned(name, "Expected a command enum"));
    };
    let change_ty = match &into {
        None => format_ident!("Change"),
        Some(_) => format_ident!("{}Change", name),
    };
    let target = match &into {
        Some(t) => quote!(#t),
        None => quote!(#name),
    };
    let mut change_variants = Vec::new();
    let mut action_arms = Vec::new();
    let mut observe_arms = Vec::new();
    let mut predict_arms = Vec::new();
    let mut wrote_arms = Vec::new();
    let mut writes_arms = Vec::new();
    let mut reached_arms = Vec::new();
    let mut part_arms = Vec::new();
    let mut record_arms = Vec::new();
    let mut inverse_arms = Vec::new();
    let mut rebase_arms = Vec::new();
    let mut name_arms = Vec::new();
    let mut compares_arms = Vec::new();
    let mut submission_arms = Vec::new();
    let mut is_secret_arms = Vec::new();
    let mut redact_arms = Vec::new();
    let mut persist_arms = Vec::new();
    let mut contract_stmts = Vec::new();
    let mut edits = Vec::new();
    let mut probes = Vec::new();
    let mut selectors = Vec::new();
    for v in data.variants {
        let variant = v.ident;
        let is_flatten = v.attrs.iter().any(|a| a.path().is_ident("flatten"));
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
        if is_flatten {
            if let Some(attr) = v
                .attrs
                .iter()
                .find(|a| a.path().is_ident("edit") || a.path().is_ident("form"))
            {
                return Err(syn::Error::new_spanned(
                    attr,
                    "#[flatten] delegates #[edit] and #[form] to the inner enum",
                ));
            }
            change_variants.push(quote!(#variant(<#ty as ::c1::Dispatch<#model>>::Change)));
            action_arms.push(
                quote!(Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::action(sub).map(#change_ty::#variant)),
            );
            observe_arms.push(
                quote!(#change_ty::#variant(c) => <#ty as ::c1::Dispatch<#model>>::observe(c, model, receipt)),
            );
            predict_arms.push(
                quote!(#change_ty::#variant(c) => <#ty as ::c1::Dispatch<#model>>::predict(c, model)),
            );
            wrote_arms.push(
                quote!(#change_ty::#variant(c) => <#ty as ::c1::Dispatch<#model>>::wrote(c, version)),
            );
            writes_arms.push(
                quote!(#change_ty::#variant(c) => <#ty as ::c1::Dispatch<#model>>::writes(c)),
            );
            reached_arms.push(
                quote!(#change_ty::#variant(c) => <#ty as ::c1::Dispatch<#model>>::reached(c, model, version)),
            );
            part_arms
                .push(quote!(Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::part(sub)));
            record_arms
                .push(quote!(Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::record(sub)));
            inverse_arms.push(
                quote!(Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::inverse(sub).map(Self::#variant)),
            );
            rebase_arms.push(quote!(
                Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::rebase(sub, model)
                    .map(|(now, mine)| (Self::#variant(now), Self::#variant(mine)))
            ));
            name_arms
                .push(quote!(Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::name(sub)));
            compares_arms.push(
                quote!(Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::compares(sub)),
            );
            submission_arms.push(
                quote!(Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::submission(sub)),
            );
            is_secret_arms.push(
                quote!(Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::is_secret(sub)),
            );
            redact_arms.push(
                quote!(Self::#variant(sub) => Self::#variant(<#ty as ::c1::Dispatch<#model>>::redact_for_storage(sub))),
            );
            persist_arms.push(
                quote!(#change_ty::#variant(c) => <#ty as ::c1::Dispatch<#model>>::persist(c, grant).await),
            );
            probes.push(quote! {
                Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::probe_input(sub, model),
            });
            selectors.push(quote! {
                Self::#variant(sub) => <#ty as ::c1::Dispatch<#model>>::form_field(sub, name),
            });
            contract_stmts.push(quote!(all.extend(<#ty as ::c1::Dispatch<#model>>::contracts());));
            continue;
        }
        let wrap_init = if into.is_some() {
            quote!(<#target as ::std::convert::From<#name>>::from(#name::#variant(self)))
        } else {
            quote!(#name::#variant(self))
        };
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
            let project = if into.is_some() {
                quote! {
                    match <#target as ::c1::Flatten<#name>>::sub_mut(command) {
                        Some(#name::#variant(v)) => Some(&mut v.#field),
                        _ => None,
                    }
                }
            } else {
                quote! {
                    #[allow(unreachable_patterns)]
                    match command {
                        #name::#variant(v) => Some(&mut v.#field),
                        _ => None,
                    }
                }
            };
            edits.push(quote! {
                impl ::c1::Editable<#target> for #ty {
                    type Value=#codec;
                    fn text(&self)->&str { &self.#field }
                    fn edit(self)->::c1::TextEdit<#target,#codec> {
                        // The text editor, validated change and resident row must agree.
                        type Checked = <#ty as ::c1::Operation<#model>>::Change;
                        type Row = <Checked as ::c1::Effect<#model>>::Row;
                        let _: fn(&Checked)->&#codec=|c|&c.#field;
                        let _: fn(&Row)->&#codec=|r|&r.#field;
                        ::c1::TextEdit::new(concat!(stringify!(#variant),".",stringify!(#field)),#label,#wrap_init,|command| {
                            #project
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
            let project = if into.is_some() {
                quote! {
                    match <#target as ::c1::Flatten<#name>>::sub_mut(cmd) {
                        Some(#name::#variant(v)) => Some(&mut v.#field),
                        _ => None,
                    }
                }
            } else {
                quote! {
                    #[allow(unreachable_patterns)]
                    match cmd {
                        #name::#variant(v) => Some(&mut v.#field),
                        _ => None,
                    }
                }
            };
            edits.push(quote! {
                impl #ty {
                    /// Expose only the declared draft to both renderer and inspector.
                    pub fn fields(self) -> ::c1::Fields<#target,#value> {
                        ::c1::Fields::bound::<#model>(#property,#wrap_init,|cmd| {
                            #project
                        })
                    }
                }
            });
        }
        let field_expr = input.unwrap_or(quote!(None));
        let draft_expr = draft.unwrap_or(quote!(None));
        change_variants.push(quote!(#variant(<#ty as ::c1::Operation<#model>>::Change)));
        action_arms.push(
            quote!(Self::#variant(value) => <#ty as ::c1::Operation<#model>>::bind(value).map(#change_ty::#variant)),
        );
        observe_arms.push(
            quote!(#change_ty::#variant(c) => ::c1::Effect::observe(c, model, receipt.into())),
        );
        predict_arms.push(quote!(#change_ty::#variant(c) => ::c1::Effect::predict(c, model)));
        wrote_arms
            .push(quote!(#change_ty::#variant(c) => ::c1::Effect::<#model>::wrote(c, version)));
        writes_arms.push(quote!(#change_ty::#variant(c) => ::c1::Effect::<#model>::writes(c)));
        reached_arms
            .push(quote!(#change_ty::#variant(c) => ::c1::Effect::reached(c, model, version)));
        part_arms.push(quote!(Self::#variant(v) => ::c1::Operation::<#model>::part(v)));
        record_arms.push(quote!(
            Self::#variant(v) => ::c1::Operation::<#model>::bind(v).record(
                <#model as ::c1::HasRows<<<#ty as ::c1::Operation<#model>>::Change as ::c1::Effect<#model>>::Row>>::RELATION
            )
        ));
        inverse_arms.push(
            quote!(Self::#variant(v) => ::c1::Operation::<#model>::inverse(v).map(Self::#variant)),
        );
        rebase_arms.push(quote!(
            Self::#variant(v) => ::c1::Operation::<#model>::rebase(v, model)
                .map(|(now, mine)| (Self::#variant(now), Self::#variant(mine)))
        ));
        name_arms.push(quote!(Self::#variant(_) => stringify!(#variant)));
        compares_arms.push(
            quote!(Self::#variant(_) => <<#ty as ::c1::Operation<#model>>::Change as ::c1::Effect<#model>>::COMPARES),
        );
        submission_arms.push(quote!(Self::#variant(_) => <#ty as ::c1::Operation<#model>>::SUBMIT));
        is_secret_arms.push(quote!(Self::#variant(_) => <#ty as ::c1::Operation<#model>>::SECRET));
        redact_arms.push(quote!(Self::#variant(v) => Self::#variant(::c1::Operation::<#model>::redact_for_storage(v))));
        persist_arms.push(quote!(#change_ty::#variant(c) => grant.apply::<#model, _>(c).await));
        contract_stmts.push(quote!(
            all.push(::c1::Contract::of::<#model, #ty>(stringify!(#variant), #field_expr, #draft_expr));
        ));
    }
    Ok(quote! {
        pub enum #change_ty {
            #(#change_variants),*
        }
        impl ::c1::Dispatch<#model> for #name {
            type Change = #change_ty;
            fn action(&self)->::c1::Action<'_,#model,Self::Change>{
                match self {#(#action_arms),*}
            }
            fn observe(change:&Self::Change,model:&#model,receipt: ::uuid::Uuid)->::c1::Observation {
                match change {#(#observe_arms),*}
            }
            fn predict(change:&Self::Change,model:&#model)->Option<#model> {
                match change {#(#predict_arms),*}
            }
            fn wrote(change: &mut Self::Change, version: i32) {
                match change {#(#wrote_arms),*}
            }
            fn writes(change:&Self::Change)->Option<i32> {
                match change {#(#writes_arms),*}
            }
            fn reached(change:&Self::Change,model:&#model,version:i32)->bool {
                match change {#(#reached_arms),*}
            }
            fn part(&self)->&'static str {
                match self {#(#part_arms),*}
            }
            fn record(&self)->Option<::uuid::Uuid> {
                match self {#(#record_arms),*}
            }
            fn inverse(&self)->Option<Self> {
                match self {#(#inverse_arms),*}
            }
            fn rebase(&self,model:&#model)->Option<(Self,Self)> {
                match self {#(#rebase_arms),*}
            }
            fn name(&self)->&'static str {
                match self {#(#name_arms),*}
            }
            fn compares(&self)->bool {
                match self {#(#compares_arms),*}
            }
            fn submission(&self)->::c1::form::Submit {
                match self {#(#submission_arms),*}
            }
            fn is_secret(&self)->bool {
                match self {#(#is_secret_arms),*}
            }
            fn redact_for_storage(&self)->Self {
                match self {#(#redact_arms),*}
            }
            #[cfg(not(target_arch="wasm32"))]
            async fn persist(change: Self::Change, grant: ::c1::pg::Admission<'_,'_>)->Result<::c1::pg::Write<<#model as ::c1::Resource>::Refusal>,::c1::pg::Error>{
                match change{#(#persist_arms),*}
            }
            #[cfg(not(target_arch="wasm32"))]
            fn probe_input(&self, model: &#model) -> Result<Option<::c1::input::Evidence>, String> {
                let _ = model;
                #[allow(unreachable_patterns)]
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
                let mut all = Vec::new();
                #(#contract_stmts)*
                all
            }
        }
        #(#edits)*
    }
    .into())
}

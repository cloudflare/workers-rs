use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::parse::Parser;
use syn::{Error, Ident, Item, ItemImpl, ItemStruct, Result};

use crate::class;

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    // `default` is a keyword, so the export name is any identifier.
    let export = if attr.is_empty() {
        None
    } else {
        Some(Ident::parse_any.parse2(attr)?)
    };
    match syn::parse2(item)? {
        Item::Struct(target) => Ok(expand_struct(export, target)),
        Item::Impl(target) if target.trait_.is_none() => Ok(expand_impl(export, target)),
        other => Err(Error::new_spanned(
            other,
            "#[entrypoint] applies to a struct or to its inherent impl",
        )),
    }
}

fn expand_struct(export: Option<Ident>, target: ItemStruct) -> TokenStream {
    let name = &target.ident;
    let extend = class::extend(name, quote! { extend_worker_entrypoint });
    let js_name = export.iter();
    let js_class = export.iter();

    quote! {
        #target

        impl ::worker::__macro::has_entrypoint_attribute for #name {}

        const _: () = {
            use ::worker::wasm_bindgen::prelude::*;

            // As for a Durable Object, the runtime keeps calling an instance it
            // constructed before the module was reinstantiated.
            #[wasm_bindgen(
                wasm_bindgen = ::worker::wasm_bindgen,
                reinit = "reconstruct"
                #(, js_name = #js_name)*
            )]
            #[::worker::__macro::consume]
            #target

            #[wasm_bindgen(wasm_bindgen = ::worker::wasm_bindgen #(, js_class = #js_class)*)]
            impl #name {
                #[wasm_bindgen(constructor)]
                pub fn new(
                    ctx: ::worker::ExecutionContext,
                    env: <#name as ::worker::WorkerEntrypoint>::Env,
                ) -> Self {
                    <Self as ::worker::WorkerEntrypoint>::new(ctx, env)
                }
            }

            #extend
        };
    }
}

fn expand_impl(export: Option<Ident>, target: ItemImpl) -> TokenStream {
    let js_class = export.iter();
    quote! {
        #[::worker::wasm_bindgen::prelude::wasm_bindgen(
            wasm_bindgen = ::worker::wasm_bindgen
            #(, js_class = #js_class)*
        )]
        #target
    }
}

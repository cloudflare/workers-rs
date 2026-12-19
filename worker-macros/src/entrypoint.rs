use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, ItemStruct, Result};

use crate::class;

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    if !attr.is_empty() {
        return Err(Error::new_spanned(attr, "#[entrypoint] takes no arguments"));
    }
    let target: ItemStruct = syn::parse2(item)?;
    let name = &target.ident;
    let extend = class::extend(name, quote! { extend_worker_entrypoint });

    Ok(quote! {
        #target

        impl ::worker::__macro::has_entrypoint_attribute for #name {}

        const _: () = {
            use ::worker::wasm_bindgen::prelude::*;

            // As for a Durable Object, the runtime keeps calling an instance it
            // constructed before the module was reinstantiated.
            #[wasm_bindgen(wasm_bindgen = ::worker::wasm_bindgen, reinit = "reconstruct")]
            #[::worker::__macro::consume]
            #target

            #[wasm_bindgen(wasm_bindgen = ::worker::wasm_bindgen)]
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
    })
}

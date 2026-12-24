use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, Item, ItemImpl, ItemStruct, Result};

use crate::class;

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    if !attr.is_empty() {
        return Err(Error::new_spanned(attr, "#[rpc_target] takes no arguments"));
    }
    match syn::parse2(item)? {
        Item::Struct(target) => Ok(expand_struct(target)),
        Item::Impl(target) if target.trait_.is_none() => Ok(expand_impl(target)),
        other => Err(Error::new_spanned(
            other,
            "#[rpc_target] applies to a struct or to its inherent impl",
        )),
    }
}

fn expand_struct(target: ItemStruct) -> TokenStream {
    let name = &target.ident;
    let extend = class::extend(name, quote! { extend_rpc_target });

    quote! {
        #target

        const _: () = {
            use ::worker::wasm_bindgen::prelude::*;

            #[wasm_bindgen(wasm_bindgen = ::worker::wasm_bindgen)]
            #[::worker::__macro::consume]
            #target

            #extend
        };
    }
}

fn expand_impl(target: ItemImpl) -> TokenStream {
    quote! {
        #[::worker::wasm_bindgen::prelude::wasm_bindgen(
            wasm_bindgen = ::worker::wasm_bindgen
        )]
        #target
    }
}

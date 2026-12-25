use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::Ident;

/// A start function giving the exported class `name` its platform parent through
/// `::worker::__macro::#extend`. Start functions share one namespace of names.
pub fn extend(name: &Ident, extend: TokenStream) -> TokenStream {
    let start = format_ident!("__worker_extend_{name}");
    quote! {
        #[wasm_bindgen(start, private, wasm_bindgen = ::worker::wasm_bindgen)]
        #[allow(non_snake_case)]
        fn #start() {
            ::worker::__macro::#extend::<#name>();
        }
    }
}

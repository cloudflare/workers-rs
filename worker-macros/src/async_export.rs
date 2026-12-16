use proc_macro2::TokenStream;
use quote::quote;

/// How the `experimental_tokio` feature drives an async export.
#[derive(Clone, Copy)]
pub enum Tokio {
    /// A Tokio event loop per invocation, dropped when it settles: an event
    /// handler's I/O belongs to its own request.
    Isolated,
    /// The thread's shared event loop: a Durable Object is one I/O context,
    /// so its methods share a runtime.
    Ambient,
}

/// The `#[wasm_bindgen(..)]` attribute of an async export, with `wasm_bindgen` at `path`.
pub fn attribute(path: TokenStream, opts: TokenStream, tokio: Tokio) -> TokenStream {
    if cfg!(feature = "experimental_tokio") {
        let mode = match tokio {
            Tokio::Isolated => quote! { experimental_tokio = "isolated" },
            Tokio::Ambient => quote! { experimental_tokio },
        };
        // The event loop exists on emscripten alone; elsewhere the feature is inert.
        quote! {
            #[cfg_attr(target_os = "emscripten", #path(#opts, #mode))]
            #[cfg_attr(not(target_os = "emscripten"), #path(#opts))]
        }
    } else {
        quote! { #[#path(#opts)] }
    }
}

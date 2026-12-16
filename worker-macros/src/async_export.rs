use proc_macro2::TokenStream;
use quote::quote;

/// An async wasm-bindgen export resolving to `Result<JsValue, JsValue>`.
/// The body is asserted unwind-safe as under `panic = "unwind"` wasm-bindgen
/// requires it of the exported future, and handler futures hold
/// `worker::Error`. The body runs under the span active when the export was
/// invoked; see `worker::observability::in_current_span`.
///
/// How the `experimental_tokio` feature drives the export.
#[derive(Clone, Copy)]
pub enum Tokio {
    /// A Tokio event loop per invocation, dropped when it settles: an event
    /// handler's I/O belongs to its own request.
    Isolated,
    /// The thread's shared event loop: a Durable Object is one I/O context,
    /// so its methods share a runtime, and a listener outlives a connection.
    Ambient,
}

fn async_export_with_target_opts(
    tokio: Tokio,
    emscripten_opts: TokenStream,
    non_emscripten_opts: TokenStream,
    sig: TokenStream,
    body: TokenStream,
) -> TokenStream {
    let em_opts = if emscripten_opts.is_empty() {
        emscripten_opts
    } else {
        quote! { #emscripten_opts, }
    };
    let non_em_opts = if non_emscripten_opts.is_empty() {
        non_emscripten_opts
    } else {
        quote! { #non_emscripten_opts, }
    };
    let emscripten_attr = if cfg!(feature = "experimental_tokio") {
        let mode = match tokio {
            Tokio::Isolated => quote! { experimental_tokio = "isolated" },
            Tokio::Ambient => quote! { experimental_tokio },
        };
        // The event loop exists on emscripten alone; elsewhere the feature is inert.
        quote! { #[cfg_attr(target_os = "emscripten", wasm_bindgen(#em_opts #mode))] }
    } else {
        quote! { #[cfg_attr(target_os = "emscripten", wasm_bindgen(#em_opts))] }
    };
    let non_emscripten_attr = quote! {
        #[cfg_attr(not(target_os = "emscripten"), wasm_bindgen(#non_em_opts))]
    };
    quote! {
        #emscripten_attr
        #non_emscripten_attr
        pub async fn #sig -> ::std::result::Result<::worker::wasm_bindgen::JsValue, ::worker::wasm_bindgen::JsValue> {
            ::std::panic::AssertUnwindSafe(::worker::observability::in_current_span(async move { #body })).await
        }
    }
}

pub fn async_export(
    tokio: Tokio,
    opts: TokenStream,
    sig: TokenStream,
    body: TokenStream,
) -> TokenStream {
    async_export_with_target_opts(tokio, opts.clone(), opts, sig, body)
}

/// The same for a free function, placed in `mod_name` with `uses` in scope.
pub fn async_export_mod(
    mod_name: &proc_macro2::Ident,
    uses: TokenStream,
    sig: TokenStream,
    body: TokenStream,
) -> TokenStream {
    let export = async_export_with_target_opts(
        Tokio::Isolated,
        quote! {
            wasm_bindgen=::worker::wasm_bindgen,
            wasm_bindgen_futures=::worker::wasm_bindgen_futures,
            js_sys=::worker::js_sys
        },
        quote! {
            wasm_bindgen=::worker::wasm_bindgen,
            wasm_bindgen_futures=::worker::executor,
            js_sys=::worker::executor::__js_sys
        },
        sig,
        body,
    );
    quote! {
        mod #mod_name {
            use ::worker::wasm_bindgen::prelude::wasm_bindgen;
            #uses
            #export
        }
    }
}

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, Ident, ItemStruct, Result};

use crate::async_export::{self, Tokio};
use crate::class;

#[derive(Clone, Copy)]
enum Methods {
    All,
    Fetch,
    Alarm,
    WebSocket,
}

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    let methods = if attr.is_empty() {
        Methods::All
    } else {
        let ident: Ident = syn::parse2(attr)?;
        match ident.to_string().as_str() {
            "fetch" => Methods::Fetch,
            "alarm" => Methods::Alarm,
            "websocket" => Methods::WebSocket,
            _ => {
                return Err(Error::new(
                    ident.span(),
                    "expected `fetch`, `alarm` or `websocket`, e.g. #[durable_object(alarm)]",
                ))
            }
        }
    };
    let target: ItemStruct = syn::parse2(item)?;
    let name = &target.ident;

    // The methods of one object share the thread's event loop.
    let export = |name: TokenStream| {
        async_export::attribute(
            quote! { wasm_bindgen },
            quote! { js_name = #name },
            Tokio::Ambient,
        )
    };
    let export_fetch = export(quote! { fetch });
    let export_alarm = export(quote! { alarm });
    let export_message = export(quote! { webSocketMessage });
    let export_close = export(quote! { webSocketClose });
    let export_error = export(quote! { webSocketError });

    let alarm = match methods {
        Methods::All | Methods::Alarm => quote! {
            #export_alarm
            pub async fn alarm(&self) -> ::core::result::Result<(), JsValue> {
                ::std::panic::AssertUnwindSafe(async move {
                    <Self as ::worker::DurableObject>::alarm(self).await.map_err(JsValue::from)
                })
                .await
            }
        },
        Methods::Fetch | Methods::WebSocket => quote! {},
    };
    let websocket = match methods {
        Methods::All | Methods::WebSocket => quote! {
            #export_message
            pub async fn websocket_message(
                &self,
                ws: ::worker::WebSocket,
                message: ::worker::DataKind,
            ) -> ::core::result::Result<(), JsValue> {
                ::std::panic::AssertUnwindSafe(async move {
                    <Self as ::worker::DurableObject>::websocket_message(self, ws, message)
                        .await
                        .map_err(JsValue::from)
                })
                .await
            }

            #export_close
            pub async fn websocket_close(
                &self,
                ws: ::worker::WebSocket,
                code: usize,
                reason: String,
                was_clean: bool,
            ) -> ::core::result::Result<(), JsValue> {
                ::std::panic::AssertUnwindSafe(async move {
                    <Self as ::worker::DurableObject>::websocket_close(
                        self, ws, code, reason, was_clean,
                    )
                    .await
                    .map_err(JsValue::from)
                })
                .await
            }

            #export_error
            pub async fn websocket_error(
                &self,
                ws: ::worker::WebSocket,
                error: JsValue,
            ) -> ::core::result::Result<(), JsValue> {
                ::std::panic::AssertUnwindSafe(async move {
                    <Self as ::worker::DurableObject>::websocket_error(
                        self, ws, ::worker::Error::from(error),
                    )
                    .await
                    .map_err(JsValue::from)
                })
                .await
            }
        },
        Methods::Fetch | Methods::Alarm => quote! {},
    };

    let extend = class::extend(name, quote! { extend_durable_object });

    Ok(quote! {
        #target

        impl ::worker::__macro::has_durable_object_attribute for #name {}

        const _: () = {
            use ::worker::wasm_bindgen::prelude::*;

            // After a trap the glue reinstantiates the module; the runtime keeps
            // calling the Durable Object instances it already constructed, so
            // they are rebuilt from their `(state, env)` on next use.
            #[wasm_bindgen(wasm_bindgen = ::worker::wasm_bindgen, reinit = "reconstruct")]
            #[::worker::__macro::consume]
            #target

            // Each body is asserted unwind-safe, which wasm-bindgen requires of an
            // exported future under `panic = "unwind"`: these hold `worker::Error`.
            #[wasm_bindgen(
                wasm_bindgen = ::worker::wasm_bindgen,
                wasm_bindgen_futures = ::worker::wasm_bindgen_futures,
                js_sys = ::worker::js_sys
            )]
            impl #name {
                #[wasm_bindgen(constructor)]
                pub fn new(
                    state: ::worker::DurableObjectState,
                    env: <#name as ::worker::DurableObject>::Env,
                ) -> Self {
                    <Self as ::worker::DurableObject>::new(state, env)
                }

                #export_fetch
                pub async fn fetch(
                    &self,
                    req: ::worker::Request,
                ) -> ::core::result::Result<::worker::Response, JsValue> {
                    ::std::panic::AssertUnwindSafe(async move {
                        <Self as ::worker::DurableObject>::fetch(self, req)
                            .await
                            .map_err(JsValue::from)
                    })
                    .await
                }

                #alarm

                #websocket
            }

            #extend
        };
    })
}

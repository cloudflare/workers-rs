use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    FnArg, GenericArgument, ImplItem, ImplItemFn, ItemImpl, ItemStruct, Pat, PathArguments,
    ReturnType, Type, Visibility,
};

use crate::async_export::{async_export, Tokio};

pub fn expand_macro(attr: TokenStream, tokens: TokenStream) -> syn::Result<TokenStream> {
    if !attr.is_empty() {
        return Err(syn::Error::new_spanned(
            attr,
            "#[entrypoint] does not accept arguments",
        ));
    }

    if let Ok(item_struct) = syn::parse2::<ItemStruct>(tokens.clone()) {
        return Ok(expand_struct(item_struct));
    }

    if let Ok(item_impl) = syn::parse2::<ItemImpl>(tokens.clone()) {
        return expand_impl(item_impl);
    }

    Err(syn::Error::new(
        proc_macro2::Span::call_site(),
        "#[entrypoint] can only be applied to a struct or inherent impl block",
    ))
}

fn expand_struct(target: ItemStruct) -> TokenStream {
    let ident = &target.ident;
    let (impl_generics, ty_generics, where_clause) = target.generics.split_for_impl();
    quote! {
        #target

        // A `WorkerEntrypoint` instance is constructed per invocation and not
        // reused across requests after a panic, so holding interior-mutable
        // request state (e.g. `Rc<RefCell<...>>`) does not violate unwind
        // safety across boundaries.
        impl #impl_generics ::std::panic::UnwindSafe for #ident #ty_generics #where_clause {}
        impl #impl_generics ::std::panic::RefUnwindSafe for #ident #ty_generics #where_clause {}

        const _: () = {
            use ::worker::wasm_bindgen::prelude::*;

            #[wasm_bindgen(wasm_bindgen=::worker::wasm_bindgen)]
            #[::worker::consume]
            #target
        };
    }
}

fn expand_impl(item_impl: ItemImpl) -> syn::Result<TokenStream> {
    if item_impl.trait_.is_some() {
        return Err(syn::Error::new_spanned(
            &item_impl,
            "#[entrypoint] can only be applied to inherent `impl` blocks, not trait impls",
        ));
    }

    let self_ty = &item_impl.self_ty;
    let mut bindgen_methods = Vec::new();
    let mut has_constructor = false;

    // Marker inspected by worker-build's shim so it wires WorkerEntrypoint as the
    // prototype instead of DurableObject.
    bindgen_methods.push(quote! {
        #[wasm_bindgen(js_name = __worker_entrypoint)]
        pub fn __worker_entrypoint_marker() -> bool {
            true
        }
    });

    for item in &item_impl.items {
        let ImplItem::Fn(method) = item else {
            continue;
        };
        if !matches!(method.vis, Visibility::Public(_)) {
            continue;
        }

        let name = &method.sig.ident;
        let has_receiver = method
            .sig
            .inputs
            .first()
            .is_some_and(|arg| matches!(arg, FnArg::Receiver(_)));

        if !has_receiver && name == "new" {
            has_constructor = true;
            bindgen_methods.push(expand_constructor(method)?);
            continue;
        }

        if !has_receiver {
            continue;
        }

        if name == "fetch" && method.sig.asyncness.is_some() {
            bindgen_methods.push(expand_fetch(method)?);
        } else if method.sig.asyncness.is_some() {
            bindgen_methods.push(expand_async_method(method)?);
        } else {
            bindgen_methods.push(expand_sync_method(method)?);
        }
    }

    if !has_constructor {
        return Err(syn::Error::new_spanned(
            &item_impl.self_ty,
            "#[entrypoint] impl block must define `pub fn new(ctx: Context, env: Env) -> Self` (or `pub fn new() -> Self`)",
        ));
    }

    Ok(quote! {
        #item_impl

        const _: () = {
            use ::worker::wasm_bindgen::prelude::*;

            #[wasm_bindgen(
                wasm_bindgen=::worker::wasm_bindgen,
                wasm_bindgen_futures=::worker::wasm_bindgen_futures,
                js_sys=::worker::js_sys
            )]
            impl #self_ty {
                #(#bindgen_methods)*
            }
        };
    })
}

fn expand_constructor(method: &ImplItemFn) -> syn::Result<TokenStream> {
    let inputs: Vec<_> = method.sig.inputs.iter().collect();
    match inputs.len() {
        0 => Ok(quote! {
            #[wasm_bindgen(constructor)]
            pub fn __worker_entrypoint_new(
                _ctx: ::worker::worker_sys::Context,
                _env: ::worker::Env,
            ) -> Self {
                Self::new()
            }
        }),
        2 => {
            let ctx_conv = match inputs[0] {
                FnArg::Typed(pat_ty) if is_worker_context(&pat_ty.ty) => {
                    quote! { ::worker::Context::new(ctx) }
                }
                _ => quote! { ctx },
            };
            Ok(quote! {
                #[wasm_bindgen(constructor)]
                pub fn __worker_entrypoint_new(
                    ctx: ::worker::worker_sys::Context,
                    env: ::worker::Env,
                ) -> Self {
                    Self::new(#ctx_conv, env)
                }
            })
        }
        _ => Err(syn::Error::new_spanned(
            &method.sig,
            "#[entrypoint] `new` must take either `()` or `(ctx: Context, env: Env)`",
        )),
    }
}

fn expand_fetch(method: &ImplItemFn) -> syn::Result<TokenStream> {
    let receiver = method.sig.inputs.first().unwrap();
    let req_arg = method.sig.inputs.iter().nth(1).ok_or_else(|| {
        syn::Error::new_spanned(
            &method.sig,
            "#[entrypoint] `fetch` must take `(&self, req: Request)`",
        )
    })?;
    let FnArg::Typed(req_pat_ty) = req_arg else {
        return Err(syn::Error::new_spanned(
            req_arg,
            "expected typed request parameter",
        ));
    };

    let req_conv = if is_http_request(&req_pat_ty.ty) {
        quote! { ::worker::request_from_wasm(req)? }
    } else if is_web_sys_request(&req_pat_ty.ty) {
        quote! { req }
    } else {
        quote! { req.into() }
    };

    let resp_ty = match &method.sig.output {
        ReturnType::Type(_, ty) => extract_result_ok_type(ty).unwrap_or(ty),
        ReturnType::Default => {
            return Err(syn::Error::new_spanned(
                &method.sig,
                "#[entrypoint] `fetch` must return a Response or Result<Response>",
            ));
        }
    };

    let resp_conv = if is_http_response(resp_ty) {
        quote! {
            ::worker::response_to_wasm(resp)
                .map_err(::worker::wasm_bindgen::JsValue::from)?
        }
    } else {
        quote! { ::worker::worker_sys::web_sys::Response::from(resp) }
    };

    let body = if is_result_type(&method.sig.output) {
        quote! {
            let req = #req_conv;
            let resp = Self::fetch(self, req).await
                .map_err(::worker::wasm_bindgen::JsValue::from)?;
            Ok(::worker::wasm_bindgen::JsValue::from(#resp_conv))
        }
    } else {
        quote! {
            let req = #req_conv;
            let resp = Self::fetch(self, req).await;
            Ok(::worker::wasm_bindgen::JsValue::from(#resp_conv))
        }
    };

    Ok(async_export(
        Tokio::Isolated,
        quote! { js_name = fetch },
        quote! { __worker_entrypoint_fetch(#receiver, req: ::worker::worker_sys::web_sys::Request) },
        body,
    ))
}

fn expand_async_method(method: &ImplItemFn) -> syn::Result<TokenStream> {
    let ident = &method.sig.ident;
    let wrapper_ident = syn::Ident::new(&format!("__worker_entrypoint_{ident}"), ident.span());
    let receiver = method.sig.inputs.first().unwrap();

    let mut wrapper_params = vec![quote! { #receiver }];
    let mut call_args = Vec::new();

    for (idx, arg) in method.sig.inputs.iter().skip(1).enumerate() {
        let FnArg::Typed(pat_ty) = arg else {
            return Err(syn::Error::new_spanned(arg, "unexpected receiver argument"));
        };
        let ty = &pat_ty.ty;
        let param_ident = match &*pat_ty.pat {
            Pat::Ident(pi) => pi.ident.clone(),
            _ => syn::Ident::new(&format!("__arg_{idx}"), ident.span()),
        };
        wrapper_params.push(quote! { #param_ident: #ty });
        call_args.push(quote! { #param_ident });
    }

    let body = match &method.sig.output {
        ReturnType::Default => quote! {
            Self::#ident(self, #(#call_args),*).await;
            Ok(::worker::wasm_bindgen::JsValue::UNDEFINED)
        },
        ReturnType::Type(_, ty) => {
            if let Some(ok_ty) = extract_result_ok_type(ty) {
                if is_unit_type(ok_ty) {
                    quote! {
                        Self::#ident(self, #(#call_args),*).await
                            .map(|()| ::worker::wasm_bindgen::JsValue::UNDEFINED)
                            .map_err(::worker::wasm_bindgen::JsValue::from)
                    }
                } else {
                    quote! {
                        Self::#ident(self, #(#call_args),*).await
                            .map(::worker::wasm_bindgen::JsValue::from)
                            .map_err(::worker::wasm_bindgen::JsValue::from)
                    }
                }
            } else if is_unit_type(ty) {
                quote! {
                    Self::#ident(self, #(#call_args),*).await;
                    Ok(::worker::wasm_bindgen::JsValue::UNDEFINED)
                }
            } else {
                quote! {
                    let val = Self::#ident(self, #(#call_args),*).await;
                    Ok(::worker::wasm_bindgen::JsValue::from(val))
                }
            }
        }
    };

    Ok(async_export(
        Tokio::Isolated,
        quote! { js_name = #ident },
        quote! { #wrapper_ident(#(#wrapper_params),*) },
        body,
    ))
}

fn expand_sync_method(method: &ImplItemFn) -> syn::Result<TokenStream> {
    let ident = &method.sig.ident;
    let wrapper_ident = syn::Ident::new(&format!("__worker_entrypoint_{ident}"), ident.span());
    let receiver = method.sig.inputs.first().unwrap();

    let mut wrapper_params = vec![quote! { #receiver }];
    let mut call_args = Vec::new();

    for (idx, arg) in method.sig.inputs.iter().skip(1).enumerate() {
        let FnArg::Typed(pat_ty) = arg else {
            return Err(syn::Error::new_spanned(arg, "unexpected receiver argument"));
        };
        let ty = &pat_ty.ty;
        let param_ident = match &*pat_ty.pat {
            Pat::Ident(pi) => pi.ident.clone(),
            _ => syn::Ident::new(&format!("__arg_{idx}"), ident.span()),
        };
        wrapper_params.push(quote! { #param_ident: #ty });
        call_args.push(quote! { #param_ident });
    }

    let output = &method.sig.output;
    if let ReturnType::Type(_, ty) = output {
        if let Some(ok_ty) = extract_result_ok_type(ty) {
            let map_ok = if is_unit_type(ok_ty) {
                quote! { |()| ::worker::wasm_bindgen::JsValue::UNDEFINED }
            } else {
                quote! { ::worker::wasm_bindgen::JsValue::from }
            };
            return Ok(quote! {
                #[wasm_bindgen(js_name = #ident)]
                pub fn #wrapper_ident(
                    #(#wrapper_params),*
                ) -> ::std::result::Result<
                    ::worker::wasm_bindgen::JsValue,
                    ::worker::wasm_bindgen::JsValue,
                > {
                    Self::#ident(self, #(#call_args),*)
                        .map(#map_ok)
                        .map_err(::worker::wasm_bindgen::JsValue::from)
                }
            });
        }
    }

    Ok(quote! {
        #[wasm_bindgen(js_name = #ident)]
        pub fn #wrapper_ident(#(#wrapper_params),*) #output {
            Self::#ident(self, #(#call_args),*)
        }
    })
}

fn last_segment_ident(ty: &Type) -> Option<&syn::Ident> {
    if let Type::Path(tp) = ty {
        tp.path.segments.last().map(|s| &s.ident)
    } else {
        None
    }
}

fn is_worker_context(ty: &Type) -> bool {
    if let Type::Path(tp) = ty {
        let segs: Vec<_> = tp
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        // `worker_sys::Context` is raw JS; `Context` or `worker::Context` is the Rust wrapper.
        segs.last().is_some_and(|s| s == "Context") && !segs.iter().any(|s| s == "worker_sys")
    } else {
        false
    }
}

fn is_web_sys_request(ty: &Type) -> bool {
    if let Type::Path(tp) = ty {
        let segs: Vec<_> = tp
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        segs.last().is_some_and(|s| s == "Request") && segs.iter().any(|s| s == "web_sys")
    } else {
        false
    }
}

fn is_http_request(ty: &Type) -> bool {
    last_segment_ident(ty).is_some_and(|id| id == "HttpRequest")
}

fn is_http_response(ty: &Type) -> bool {
    last_segment_ident(ty).is_some_and(|id| id == "HttpResponse")
}

fn is_unit_type(ty: &Type) -> bool {
    matches!(ty, Type::Tuple(t) if t.elems.is_empty())
}

fn is_result_type(ret: &ReturnType) -> bool {
    matches!(ret, ReturnType::Type(_, ty) if extract_result_ok_type(ty).is_some())
}

fn extract_result_ok_type(ty: &Type) -> Option<&Type> {
    let Type::Path(tp) = ty else { return None };
    let last = tp.path.segments.last()?;
    if last.ident != "Result" {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    match args.args.first()? {
        GenericArgument::Type(ok_ty) => Some(ok_ty),
        _ => None,
    }
}

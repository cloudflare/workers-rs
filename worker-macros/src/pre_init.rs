use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{spanned::Spanned, Error, Item, ItemFn, ItemStatic, ReturnType, StaticMutability};

/// The export a `#[pre_init]` function gets.
const FN_EXPORT: &str = "__worker_pre_init_fn";
/// The prefix of the export each `#[pre_init]` static gets. The exports run
/// in byte order of their names, so the statics run before the function.
const STATIC_EXPORT_PREFIX: &str = "__worker_pre_init$";
/// The custom section wasm-bindgen finds pre-init exports in.
const SECTION: &str = "__wasm_bindgen_pre_init";

/// Lists the export `name`, an expression for a `&str`, in [`SECTION`].
fn section_entry(name: TokenStream) -> TokenStream {
    quote! {
        const _: () = {
            const EXPORT: &str = #name;
            #[unsafe(link_section = #SECTION)]
            #[used]
            static ENTRY: [u8; EXPORT.len() + 1] = ::worker::__pre_init_section_entry(EXPORT);
        };
    }
}

pub fn expand_macro(attr: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    if !attr.is_empty() {
        return Err(Error::new(attr.span(), "#[pre_init] takes no arguments"));
    }
    match syn::parse2::<Item>(item)? {
        Item::Fn(input_fn) => expand_fn(input_fn),
        Item::Static(input_static) => expand_static(input_static),
        other => Err(Error::new(
            other.span(),
            "#[pre_init] goes on a function or a static",
        )),
    }
}

fn expand_fn(input_fn: ItemFn) -> syn::Result<TokenStream> {
    let sig = &input_fn.sig;
    if sig.asyncness.is_some() {
        return Err(Error::new(
            sig.span(),
            "#[pre_init] functions can't be async",
        ));
    }
    if !sig.inputs.is_empty() || !sig.generics.params.is_empty() {
        return Err(Error::new(
            sig.span(),
            "#[pre_init] functions take no arguments",
        ));
    }
    if !matches!(sig.output, ReturnType::Default) {
        return Err(Error::new(
            sig.output.span(),
            "#[pre_init] functions return nothing",
        ));
    }
    let ident = &sig.ident;
    let entry = section_entry(quote!(#FN_EXPORT));
    Ok(quote! {
        #input_fn

        #[doc(hidden)]
        #[unsafe(export_name = #FN_EXPORT)]
        pub extern "C" fn __worker_pre_init() {
            #ident()
        }

        #entry
    })
}

/// `#[pre_init] static NAME: T = expr;` becomes a `worker::PreInit` static
/// whose reads have no fallback to `expr`, and an export that builds it.
/// Nothing but that export reaches `expr`, so a snapshotted build drops it.
fn expand_static(input: ItemStatic) -> syn::Result<TokenStream> {
    if let StaticMutability::Mut(m) = input.mutability {
        return Err(Error::new(m.span(), "#[pre_init] statics can't be `mut`"));
    }
    let ItemStatic {
        attrs,
        vis,
        ident,
        ty,
        expr,
        ..
    } = input;
    let marker = format_ident!("__WorkerPreInit_{}", ident);
    let name = ident.to_string();
    let export = quote!(concat!(#STATIC_EXPORT_PREFIX, module_path!(), "::", #name));
    let entry = section_entry(export.clone());
    Ok(quote! {
        #[doc(hidden)]
        #[allow(non_camel_case_types)]
        #vis struct #marker;

        impl ::worker::PreInitValue for #marker {
            type Value = #ty;
            const NAME: &'static str = #name;
            fn init() -> #ty {
                #expr
            }
        }

        #(#attrs)*
        #vis static #ident: ::worker::PreInit<#marker> = ::worker::PreInit::new();

        const _: () = {
            #[unsafe(export_name = #export)]
            extern "C" fn __worker_pre_init_static() {
                #ident.init();
            }
        };

        #entry
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand(item: &str) -> syn::Result<String> {
        expand_macro(TokenStream::new(), item.parse().unwrap()).map(|t| t.to_string())
    }

    #[test]
    fn static_becomes_pre_init_static_with_an_export() {
        let out = expand("pub static ROUTES: Regex = Regex::new(\"a\").unwrap();").unwrap();
        assert!(
            out.contains("pub static ROUTES : :: worker :: PreInit < __WorkerPreInit_ROUTES >"),
            "{out}"
        );
        assert!(
            out.contains("const NAME : & 'static str = \"ROUTES\""),
            "{out}"
        );
        assert!(out.contains("\"__worker_pre_init$\""), "{out}");
        assert!(out.contains("ROUTES . init ()"), "{out}");
    }

    #[test]
    fn function_keeps_its_export() {
        let out = expand("fn init() {}").unwrap();
        assert!(
            out.contains("export_name = \"__worker_pre_init_fn\""),
            "{out}"
        );
        assert!(
            out.contains("link_section = \"__wasm_bindgen_pre_init\""),
            "{out}"
        );
    }

    #[test]
    fn static_lists_its_export_in_the_section() {
        let out = expand("static X: u32 = 1;").unwrap();
        assert!(
            out.contains("link_section = \"__wasm_bindgen_pre_init\""),
            "{out}"
        );
        assert!(out.contains("__pre_init_section_entry"), "{out}");
    }

    #[test]
    fn rejects_mut_statics_and_other_items() {
        assert!(expand("static mut X: u32 = 1;").is_err());
        assert!(expand("struct S;").is_err());
        assert!(expand("async fn init() {}").is_err());
    }
}

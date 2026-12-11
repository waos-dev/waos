//! Procedural macros for WaOS guest programs (`#[wasdk::main]`).

use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::quote;
use syn::{Ident, ItemFn, ReturnType, Visibility};

/// Marks an `async fn main` entry point for a WaOS component, running it on `wasdk::block_on`.
#[proc_macro_attribute]
pub fn main(attr: TokenStream, item: TokenStream) -> TokenStream {
    if !attr.is_empty() {
        return syn::Error::new(Span::call_site(), "`#[wasdk::main]` takes no options")
            .to_compile_error()
            .into();
    }
    let mut program = syn::parse_macro_input!(item as ItemFn);
    if program.sig.asyncness.is_none() {
        return syn::Error::new_spanned(
            program.sig.fn_token,
            "`#[wasdk::main]` takes an `async fn`",
        )
        .to_compile_error()
        .into();
    }
    if !program.sig.inputs.is_empty() {
        return syn::Error::new_spanned(&program.sig.inputs, "`main` takes no arguments")
            .to_compile_error()
            .into();
    }
    if matches!(program.sig.output, ReturnType::Default) {
        program.sig.output = syn::parse_quote!(-> ());
    }
    let entry_fn = Ident::new("__wasdk_program", Span::call_site());
    program.sig.ident = entry_fn.clone();
    program.vis = Visibility::Inherited;

    quote! {
        #program

        fn main() {
            ::wasdk::__entry::run_program(#entry_fn, ::core::env!("CARGO_PKG_NAME"));
        }
    }
    .into()
}

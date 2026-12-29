//! `#[derive(Gtmpl)]` for [`gtmpl_value_ng`][gtmpl_value_ng]: it generates the
//! `From<YourStruct> for Value` implementation that turns a struct into a template
//! context for [`gtmpl-ng`][gtmpl-ng].
//!
//! ```rust
//! use gtmpl_derive_ng::Gtmpl;
//! use gtmpl_value_ng::Value;
//!
//! #[derive(Gtmpl)]
//! struct Foo {
//!     bar: u8,
//! }
//!
//! let v: Value = Foo { bar: 23 }.into();
//! ```
//!
//! A generic struct gets an implementation for every choice of parameters under which
//! its fields convert.
//!
//! Every named field is converted with `Into<Value>`, so a field type only has to
//! implement that. The generated code names `::gtmpl_value_ng::Value` by absolute
//! path, so `gtmpl_value_ng` has to be a dependency of the deriving crate too.
//!
//! The README's example is this one; a proc-macro crate cannot export the hidden item
//! that would doc-test the file itself, so the two are kept in step by hand.
//!
//! [gtmpl-ng]: https://github.com/firstdorsal/gtmpl-rust
//! [gtmpl_value_ng]: https://docs.rs/gtmpl_value_ng

use proc_macro::TokenStream;
use proc_macro2::TokenTree;
use quote::{quote, ToTokens};
use syn::ext::IdentExt;
use syn::{Data, DataStruct, DeriveInput, Field, Fields, Ident};

#[proc_macro_derive(Gtmpl)]
pub fn gtmpl_derive_ng(input: TokenStream) -> TokenStream {
    let ast = match syn::parse::<DeriveInput>(input) {
        Ok(ast) => ast,
        Err(error) => return error.to_compile_error().into(),
    };
    match implement(&ast) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

fn implement(ast: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = &ast.ident;
    let fields = named_fields(ast)?;
    let inserts = fields.iter().filter_map(|field| {
        let ident = field.ident.as_ref()?;
        // `r#type` is the field `type`: the prefix is Rust's, not part of the name.
        let key = ident.unraw().to_string();
        Some(quote! {
            m.insert(
                ::std::string::String::from(#key),
                ::core::convert::Into::into(s.#ident),
            );
        })
    });

    // A field whose type depends on a type parameter converts only for some choices of
    // it, so the implementation is bounded by exactly that. A field naming the struct
    // itself is left out: bounding `Vec<Self>` would make the bound depend on itself.
    let parameters: Vec<&Ident> = ast.generics.type_params().map(|p| &p.ident).collect();
    let mut generics = ast.generics.clone();
    for field in &fields {
        let ty = &field.ty;
        let tokens = ty.to_token_stream();
        if mentions(tokens.clone(), &parameters)
            && !mentions(tokens, &[name, &Ident::new("Self", name.span())])
        {
            generics
                .make_where_clause()
                .predicates
                .push(syn::parse_quote!(#ty: ::core::convert::Into<::gtmpl_value_ng::Value>));
        }
    }
    let (impl_generics, _, where_clause) = generics.split_for_impl();
    let (_, type_generics, _) = ast.generics.split_for_impl();

    Ok(quote! {
        impl #impl_generics ::core::convert::From<#name #type_generics>
            for ::gtmpl_value_ng::Value #where_clause
        {
            fn from(s: #name #type_generics) -> ::gtmpl_value_ng::Value {
                let mut m = ::std::collections::HashMap::new();
                #(#inserts)*
                ::gtmpl_value_ng::Value::Object(m)
            }
        }
    })
}

fn mentions(tokens: proc_macro2::TokenStream, names: &[&Ident]) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => names.iter().any(|name| ident == **name),
        TokenTree::Group(group) => mentions(group.stream(), names),
        _ => false,
    })
}

/// A template reads a context by field name, so only named fields can be represented.
/// A tuple struct has none -- deriving on one used to produce an empty object and drop
/// every field silently, so it is refused instead.
fn named_fields(ast: &DeriveInput) -> syn::Result<Vec<&Field>> {
    match ast.data {
        Data::Struct(DataStruct {
            fields: Fields::Named(ref fields),
            ..
        }) => Ok(fields.named.iter().collect()),
        Data::Struct(DataStruct {
            fields: Fields::Unit,
            ..
        }) => Ok(Vec::new()),
        Data::Struct(DataStruct {
            fields: Fields::Unnamed(ref fields),
            ..
        }) => Err(syn::Error::new_spanned(
            fields,
            "#[derive(Gtmpl)] needs named fields: a template addresses a context by \
             field name, and a tuple struct has no names to address",
        )),
        Data::Enum(ref data) => Err(syn::Error::new_spanned(
            data.enum_token,
            "#[derive(Gtmpl)] is only defined for structs, not for enums",
        )),
        Data::Union(ref data) => Err(syn::Error::new_spanned(
            data.union_token,
            "#[derive(Gtmpl)] is only defined for structs, not for unions",
        )),
    }
}

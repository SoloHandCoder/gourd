//! Macros of the `gourd-plugin` crate; use them through that crate, where they are documented.
use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{Attribute, Expr, Ident, ItemFn, Lit, LitInt, LitStr, Token, Type, Visibility, parse_macro_input};

#[derive(Default)]
struct PluginArgs {
    name: Option<LitStr>,
    version: Option<LitStr>,
    description: Option<LitStr>,
    author: Option<LitStr>,
    priority: Option<LitInt>,
}
impl Parse for PluginArgs {
    fn parse(s: ParseStream) -> syn::Result<Self> {
        let mut a = Self::default();
        while !s.is_empty() {
            let key: Ident = s.parse()?;
            s.parse::<Token![=]>()?;
            match key.to_string().as_str() {
                "name" => a.name = Some(s.parse()?),
                "version" => a.version = Some(s.parse()?),
                "description" => a.description = Some(s.parse()?),
                "author" => a.author = Some(s.parse()?),
                "priority" => a.priority = Some(s.parse()?),
                _ => return Err(syn::Error::new(key.span(), "expected name, version, description, author or priority")),
            }
            if !s.is_empty() {
                s.parse::<Token![,]>()?;
            }
        }
        if let Some(n) = &a.name {
            let v = n.value();
            if v.is_empty() || v.len() > 40 || !v.chars().all(|c| c.is_ascii_alphanumeric() || "-_ ".contains(c)) || v.trim() != v {
                return Err(syn::Error::new(n.span(), "a plugin name has 1 to 40 letters, digits, spaces, - or _"));
            }
        }
        Ok(a)
    }
}

#[proc_macro_attribute]
pub fn plugin(args: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(args as PluginArgs);
    let f = parse_macro_input!(item as ItemFn);
    if f.sig.inputs.len() != 1 {
        let e = syn::Error::new_spanned(&f.sig, "a plugin starts with `fn main(server: &mut Setup)`").to_compile_error();
        return e.into();
    }
    let main = &f.sig.ident;
    let or_env = |v: Option<LitStr>, env: &str| v.map_or_else(|| quote!(env!(#env)), |v| quote!(#v));
    let name = or_env(args.name, "CARGO_PKG_NAME");
    let version = or_env(args.version, "CARGO_PKG_VERSION");
    let description = or_env(args.description, "CARGO_PKG_DESCRIPTION");
    let author = or_env(args.author, "CARGO_PKG_AUTHORS");
    let priority = args.priority.map_or_else(|| quote!(0), |p| quote!(#p));
    quote! {
        #f
        const _: () = {
            fn __gourd_main(server: &mut ::gourd_plugin::Setup) {
                ::gourd_plugin::__rt::finish_main(#main(server));
            }
            const PLUGIN: ::gourd_plugin::__rt::Plugin = ::gourd_plugin::__rt::Plugin {
                name: #name,
                version: #version,
                description: #description,
                author: #author,
                priority: #priority,
                main: __gourd_main,
            };
            #[cfg(target_arch = "wasm32")]
            #[unsafe(no_mangle)]
            extern "C" fn gourd_abi() -> u32 {
                // the launcher finds this in the file, without running it; a section of its own would not survive `strip`
                ::core::hint::black_box(concat!("\x01gourd.plugin\x01", #name, "\n", #version, "\n", #author, "\n", #description, "\x01"));
                ::gourd_plugin::__rt::ABI
            }
            #[cfg(target_arch = "wasm32")]
            #[unsafe(no_mangle)]
            extern "C" fn gourd_alloc(len: usize) -> *mut u8 {
                ::gourd_plugin::__rt::alloc(len)
            }
            #[cfg(target_arch = "wasm32")]
            #[unsafe(no_mangle)]
            extern "C" fn gourd_call(ptr: *mut u8, len: usize) -> u64 {
                // SAFETY: only the server calls this, with a buffer from `gourd_alloc`.
                unsafe { ::gourd_plugin::__rt::entry(&PLUGIN, ptr, len) }
            }
            #[cfg(not(target_arch = "wasm32"))]
            const _: &::gourd_plugin::__rt::Plugin = &PLUGIN;
        };
    }
    .into()
}

/// Adds derives, leaving out those already there.
fn derives(attrs: &[Attribute], wanted: &[(&str, Tokens)]) -> Tokens {
    let mut have = String::new();
    for a in attrs.iter().filter(|a| a.path().is_ident("derive")) {
        have += &quote!(#a).to_string().replace([',', '(', ')', ']'], " ");
        have.push(' ');
    }
    let add = wanted.iter().filter(|(n, _)| !have.split_whitespace().any(|h| h == *n)).map(|w| &w.1);
    quote!(#[derive(#(#add),*)])
}

#[proc_macro_attribute]
pub fn data(_: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as syn::DeriveInput);
    let d = derives(
        &item.attrs,
        &[
            ("Clone", quote!(Clone)),
            ("Debug", quote!(Debug)),
            ("PartialEq", quote!(PartialEq)),
            ("Serialize", quote!(::gourd_plugin::serde::Serialize)),
            ("Deserialize", quote!(::gourd_plugin::serde::Deserialize)),
        ],
    );
    quote!(#d #[serde(crate = "::gourd_plugin::serde")] #item).into()
}

struct ConfigField {
    attrs: Vec<Attribute>,
    vis: Visibility,
    name: Ident,
    ty: Type,
    default: Option<Expr>,
}
struct ConfigStruct {
    attrs: Vec<Attribute>,
    vis: Visibility,
    name: Ident,
    fields: Vec<ConfigField>,
}
impl Parse for ConfigStruct {
    fn parse(s: ParseStream) -> syn::Result<Self> {
        let (attrs, vis) = (s.call(Attribute::parse_outer)?, s.parse()?);
        s.parse::<Token![struct]>()?;
        let name = s.parse()?;
        let body;
        syn::braced!(body in s);
        let mut fields = vec![];
        while !body.is_empty() {
            let (attrs, vis, name) = (body.call(Attribute::parse_outer)?, body.parse()?, body.parse()?);
            body.parse::<Token![:]>()?;
            let ty = body.parse()?;
            let default = if body.peek(Token![=]) {
                body.parse::<Token![=]>()?;
                Some(body.parse()?)
            } else {
                None
            };
            fields.push(ConfigField { attrs, vis, name, ty, default });
            if !body.is_empty() {
                body.parse::<Token![,]>()?;
            }
        }
        Ok(Self { attrs, vis, name, fields })
    }
}

/// Lets plain string literals stand for `String`, also inside `vec![]` and `Some()`.
fn default_value(e: &Expr) -> Tokens {
    match e {
        Expr::Lit(l) if matches!(l.lit, Lit::Str(_)) => quote!(::core::convert::Into::into(#l)),
        Expr::Array(a) => {
            let v = a.elems.iter().map(default_value);
            quote!(::core::convert::Into::into([#(#v),*]))
        }
        Expr::Macro(m) if m.mac.path.is_ident("vec") => {
            let list = m.mac.parse_body_with(syn::punctuated::Punctuated::<Expr, Token![,]>::parse_terminated);
            match list {
                Ok(l) => {
                    let v = l.iter().map(default_value);
                    quote!(::std::vec![#(#v),*])
                }
                Err(_) => quote!(#e),
            }
        }
        _ => quote!(#e),
    }
}

#[proc_macro]
pub fn config(input: TokenStream) -> TokenStream {
    let ConfigStruct { attrs, vis, name, fields } = parse_macro_input!(input as ConfigStruct);
    let (mut defs, mut defaults, mut docs) = (vec![], vec![], vec![]);
    for ConfigField { attrs, vis, name, ty, default } in &fields {
        defs.push(quote!(#(#attrs)* #vis #name: #ty));
        let value = default.as_ref().map_or_else(|| quote!(::core::default::Default::default()), default_value);
        defaults.push(quote!(#name: #value));
        let mut doc = String::new();
        for a in attrs.iter().filter(|a| a.path().is_ident("doc")) {
            if let syn::Meta::NameValue(syn::MetaNameValue { value: Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. }), .. }) = &a.meta {
                doc += s.value().trim();
                doc.push('\n');
            }
        }
        let key = name.to_string();
        let (key, doc) = (key.trim_start_matches("r#"), doc.trim_end());
        docs.push(quote!((#key, #doc)));
    }
    let d = derives(
        &attrs,
        &[
            ("Clone", quote!(Clone)),
            ("Debug", quote!(Debug)),
            ("Serialize", quote!(::gourd_plugin::serde::Serialize)),
            ("Deserialize", quote!(::gourd_plugin::serde::Deserialize)),
        ],
    );
    quote! {
        #(#attrs)* #d
        #[serde(crate = "::gourd_plugin::serde")]
        #vis struct #name { #(#defs),* }
        impl ::core::default::Default for #name {
            fn default() -> Self {
                Self { #(#defaults),* }
            }
        }
        impl #name {
            /// Reads `plugins/<name>/config.toml`, creating it or adding missing settings first.
            #vis fn load() -> &'static Self {
                ::gourd_plugin::__rt::load_config::<Self>(&[#(#docs),*])
            }
        }
    }
    .into()
}

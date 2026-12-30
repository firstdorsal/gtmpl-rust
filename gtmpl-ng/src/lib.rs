//! The Golang Templating Language for Rust.
//!
//! ## Example
//! ```rust
//! use gtmpl_ng;
//!
//! let output = gtmpl_ng::template("Finally! Some {{ . }} for Rust", "gtmpl");
//! assert_eq!(&output.unwrap(), "Finally! Some gtmpl for Rust");
//! ```

// Cutting a `str` at a byte position panics inside a multi-byte character, and the
// text here comes from templates. A new slice needs `.get(..)`, or an `#[expect]`
// that says why its positions are character boundaries. The lint only sees `[..]`,
// not methods such as `split_at` or `truncate`, which panic the same way.
#![cfg_attr(not(test), deny(clippy::string_slice))]

pub mod error;
mod exec;
pub mod funcs;
mod go_number;
mod lexer;
pub mod limits;
mod node;
mod parse;
mod print_verb;
mod printf;
mod template;
mod utils;

#[cfg(feature = "helm-functions")]
pub mod helm_functions;

#[cfg(feature = "mows-functions")]
pub mod mows_functions;

#[cfg(feature = "all-functions")]
pub mod all_functions;

#[doc(inline)]
pub use crate::template::Template;

#[doc(inline)]
pub use crate::exec::Context;

#[doc(inline)]
pub use crate::limits::Limits;

pub use error::{ErrorContext, ExecError, ParseError, StructuredError, TemplateError};

/// The value type, re-exported whole.
///
/// `Value::Number` carries a [`Number`], a number is read through [`NumberKind`], and
/// a custom function is built from [`Function`] -- so naming any of them through this
/// crate has to work, or every example that does would need a second dependency on
/// `gtmpl_value_ng` that the documented manifest never mentions.
#[doc(inline)]
pub use gtmpl_value_ng::{
    format_float, from_value, write_float, FloatFormat, FromValue, Func, FuncError, Function,
    Number, NumberKind, Value,
};

/// Why a `gtmpl_value::Value` from the published crate could not be converted.
#[cfg(feature = "gtmpl_value_compat")]
#[doc(inline)]
pub use gtmpl_value_ng::FromLegacyValueError;

/// Provides simple basic templating given just a template sting and context.
///
/// ## Example
/// ```rust
/// let output = gtmpl_ng::template("Finally! Some {{ . }} for Rust", "gtmpl");
/// assert_eq!(&output.unwrap(), "Finally! Some gtmpl for Rust");
/// ```
pub fn template<T: Into<Value>>(template_str: &str, context: T) -> Result<String, TemplateError> {
    let mut tmpl = Template::default();
    tmpl.parse(template_str)?;
    tmpl.render(&Context::from(context)).map_err(Into::into)
}

/// Compiles the README's examples as doc tests, so a documented example cannot stop
/// building without the suite noticing. Nothing is rendered into the real docs.
/// Gated on `all-functions` because some of the examples use it; CI runs with every
/// feature on, so they are all checked there.
#[cfg(all(doctest, feature = "all-functions"))]
#[doc = include_str!("../README.md")]
pub struct ReadmeExamples;

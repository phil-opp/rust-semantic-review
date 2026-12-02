//! Statics declared through a macro call, `thread_local! { … }` and
//! `lazy_static! { … }`: the analysis treats each as a static item of its
//! module, so that it is named, documented, reviewed and used like one,
//! instead of an opaque macro call.

use syn::parse::{ParseStream, Parser};
use syn::{Attribute, Expr, Ident, ItemMacro, ItemStatic, StaticMutability, Token, Type};

/// The macro that declared a static.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclMacro {
    ThreadLocal,
    LazyStatic,
}

impl DeclMacro {
    pub fn name(self) -> &'static str {
        match self {
            DeclMacro::ThreadLocal => "thread_local",
            DeclMacro::LazyStatic => "lazy_static",
        }
    }
}

/// The statics that a `thread_local!` or `lazy_static!` call declares,
/// with their spans in the file. `None` for any other macro call, and for
/// one whose tokens don't parse as such declarations.
pub fn macro_statics(m: &ItemMacro) -> Option<(DeclMacro, Vec<ItemStatic>)> {
    if m.ident.is_some() {
        return None;
    }
    let mac = match m.mac.path.segments.last()?.ident.to_string().as_str() {
        "thread_local" => DeclMacro::ThreadLocal,
        "lazy_static" => DeclMacro::LazyStatic,
        _ => return None,
    };
    let parser = |input: ParseStream| {
        let mut out = Vec::new();
        while !input.is_empty() {
            let attrs = input.call(Attribute::parse_outer)?;
            let vis = input.parse()?;
            let static_token = input.parse()?;
            if mac == DeclMacro::LazyStatic {
                input.parse::<Token![ref]>()?;
            }
            let ident: Ident = input.parse()?;
            let colon_token = input.parse()?;
            let ty: Type = input.parse()?;
            let eq_token = input.parse()?;
            let expr: Expr = input.parse()?;
            // `thread_local!` allows leaving out the last `;`.
            let semi_token = if input.is_empty() && mac == DeclMacro::ThreadLocal {
                Token![;](ident.span())
            } else {
                input.parse()?
            };
            out.push(ItemStatic {
                attrs,
                vis,
                static_token,
                mutability: StaticMutability::None,
                ident,
                colon_token,
                ty: Box::new(ty),
                eq_token,
                expr: Box::new(expr),
                semi_token,
            });
        }
        Ok(out)
    };
    let statics = parser.parse2(m.mac.tokens.clone()).ok()?;
    (!statics.is_empty()).then_some((mac, statics))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(code: &str) -> Option<(DeclMacro, Vec<String>)> {
        let m: ItemMacro = syn::parse_str(code).unwrap();
        macro_statics(&m).map(|(mac, s)| (mac, s.iter().map(|s| s.ident.to_string()).collect()))
    }

    #[test]
    fn reads_the_declared_statics() {
        assert_eq!(
            parse(
                "thread_local! {\n    /// Docs.\n    pub static A: Cell<u8> = const { Cell::new(0) };\n    static B: u8 = 1\n}"
            ),
            Some((DeclMacro::ThreadLocal, vec!["A".into(), "B".into()]))
        );
        assert_eq!(
            parse("std::thread_local!(static A: u8 = 0;);"),
            Some((DeclMacro::ThreadLocal, vec!["A".into()]))
        );
        assert_eq!(
            parse("lazy_static! { pub static ref RE: Regex = Regex::new(\"x\").unwrap(); }"),
            Some((DeclMacro::LazyStatic, vec!["RE".into()]))
        );
    }

    #[test]
    fn other_macro_calls_are_none() {
        assert_eq!(parse("println! { \"x\" }"), None);
        assert_eq!(parse("thread_local! {}"), None);
        // `lazy_static!` needs `ref`.
        assert_eq!(parse("lazy_static! { static A: u8 = 0; }"), None);
        assert_eq!(parse("macro_rules! thread_local { () => {} }"), None);
    }
}

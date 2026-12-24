//! Small shared `syn` helpers for rule implementations.

use std::collections::BTreeSet;

use proc_macro2::{TokenStream, TokenTree};
use syn::{
    Attribute, Expr, Ident, ImplItem, Item, LitStr, Macro, Meta, Pat, Token, UseTree,
    punctuated::Punctuated, visit,
};

/// Imported spellings that resolve to `std` or Tokio's process `Command`.
#[derive(Clone, Default)]
pub(super) struct ProcessCommandAliases {
    command_aliases: BTreeSet<String>,
    process_aliases: BTreeSet<String>,
}

impl ProcessCommandAliases {
    /// Record one `use` tree, including grouped and renamed imports.
    pub(super) fn collect_use(&mut self, tree: &UseTree) {
        self.collect_use_with_prefix(tree, &[]);
    }

    fn collect_use_with_prefix(&mut self, tree: &UseTree, prefix: &[String]) {
        match tree {
            UseTree::Path(path) => {
                let mut next = prefix.to_vec();
                next.push(path.ident.to_string());
                self.collect_use_with_prefix(&path.tree, &next);
            }
            UseTree::Name(name) => {
                self.record_import(prefix, &name.ident.to_string(), &name.ident.to_string());
            }
            UseTree::Rename(rename) => self.record_import(
                prefix,
                &rename.ident.to_string(),
                &rename.rename.to_string(),
            ),
            UseTree::Glob(_)
                if matches!(prefix, [root, process] if (root == "std" || root == "tokio") && process == "process") =>
            {
                let _ = self.command_aliases.insert("Command".to_owned());
            }
            UseTree::Group(group) => {
                for item in &group.items {
                    self.collect_use_with_prefix(item, prefix);
                }
            }
            UseTree::Glob(_) => {}
        }
    }

    fn record_import(&mut self, prefix: &[String], imported: &str, local: &str) {
        let mut full = prefix.to_vec();
        if imported != "self" {
            full.push(imported.to_owned());
        }
        if matches!(full.as_slice(), [root, process, command] if (root == "std" || root == "tokio") && process == "process" && command == "Command")
        {
            let _ = self.command_aliases.insert(local.to_owned());
        }
        if matches!(full.as_slice(), [root, process] if (root == "std" || root == "tokio") && process == "process")
        {
            let _ = self.process_aliases.insert(local.to_owned());
        }
    }

    /// Return whether a path resolves to a process `Command::new` constructor.
    pub(super) fn is_constructor_path(&self, path: &syn::Path) -> bool {
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        if segments.last().is_none_or(|segment| segment != "new") {
            return false;
        }
        let prefix = &segments[..segments.len().saturating_sub(1)];
        matches!(prefix, [root, process, command] if (root == "std" || root == "tokio") && process == "process" && command == "Command")
            || prefix.len() == 1 && self.command_aliases.contains(&prefix[0])
            || matches!(prefix, [process, command] if command == "Command" && self.process_aliases.contains(process))
    }
}

/// Return whether an item is available only under a `test` cfg predicate.
pub(super) fn has_cfg_test(attributes: &[Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        attribute.path().is_ident("cfg")
            && attribute
                .parse_args::<Meta>()
                .is_ok_and(|predicate| requires_test(&predicate))
    })
}

/// Whether a cfg predicate can hold only in a test build.
fn requires_test(predicate: &Meta) -> bool {
    let Meta::List(list) = predicate else {
        return matches!(predicate, Meta::Path(path) if path.is_ident("test"));
    };
    let Ok(operands) = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) else {
        return false;
    };
    if list.path.is_ident("all") {
        operands.iter().any(requires_test)
    } else {
        list.path.is_ident("any") && !operands.is_empty() && operands.iter().all(requires_test)
    }
}

/// Return the simple identifier bound by a pattern, if any.
#[must_use]
pub(super) fn pattern_name(pattern: &Pat) -> Option<String> {
    match pattern {
        Pat::Ident(ident) => Some(ident.ident.to_string()),
        Pat::Type(typed) => pattern_name(&typed.pat),
        _ => None,
    }
}

/// Return a string literal expression's value.
#[must_use]
pub(super) fn string_literal(expression: &Expr) -> Option<String> {
    match expression {
        Expr::Lit(literal) => match &literal.lit {
            syn::Lit::Str(value) => Some(value.value()),
            _ => None,
        },
        Expr::Reference(reference) => string_literal(&reference.expr),
        Expr::Paren(parenthesized) => string_literal(&parenthesized.expr),
        _ => None,
    }
}

/// Whether a literal scan reads `#[cfg(test)]` items.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum TestCode {
    Include,
    Skip,
}

/// Return every string literal of a file with its line, macro arguments
/// included. Attributes are documentation and configuration, so they are not
/// read.
pub(super) fn string_literals(file: &syn::File, test_code: TestCode) -> Vec<(usize, String)> {
    scanned(file, test_code).literals
}

/// Return every identifier of a file with its line, on the terms of
/// [`string_literals`]: each segment of an import or a path, and macro
/// arguments.
pub(super) fn identifiers(file: &syn::File, test_code: TestCode) -> Vec<(usize, String)> {
    scanned(file, test_code).identifiers
}

fn scanned(file: &syn::File, test_code: TestCode) -> StringLiteralVisitor {
    let mut visitor = StringLiteralVisitor {
        test_code,
        literals: Vec::new(),
        identifiers: Vec::new(),
    };
    visit::Visit::visit_file(&mut visitor, file);
    visitor
}

struct StringLiteralVisitor {
    test_code: TestCode,
    literals: Vec<(usize, String)>,
    identifiers: Vec<(usize, String)>,
}

impl StringLiteralVisitor {
    fn skips(&self, attributes: &[Attribute]) -> bool {
        self.test_code == TestCode::Skip && has_cfg_test(attributes)
    }

    fn push_ident(&mut self, ident: &Ident) {
        self.identifiers
            .push((ident.span().start().line, ident.to_string()));
    }

    fn scan_tokens(&mut self, tokens: TokenStream) {
        for token in tokens {
            match token {
                TokenTree::Group(group) => self.scan_tokens(group.stream()),
                TokenTree::Literal(literal) => {
                    if let Ok(parsed) = syn::parse_str::<LitStr>(&literal.to_string()) {
                        self.literals
                            .push((literal.span().start().line, parsed.value()));
                    }
                }
                TokenTree::Ident(ident) => self.push_ident(&ident),
                TokenTree::Punct(_) => {}
            }
        }
    }
}

impl<'ast> visit::Visit<'ast> for StringLiteralVisitor {
    fn visit_attribute(&mut self, _attribute: &'ast Attribute) {}

    fn visit_item(&mut self, item: &'ast Item) {
        let attributes: &[Attribute] = match item {
            Item::Const(item) => &item.attrs,
            Item::Fn(item) => &item.attrs,
            Item::Impl(item) => &item.attrs,
            Item::Macro(item) => &item.attrs,
            Item::Mod(item) => &item.attrs,
            Item::Static(item) => &item.attrs,
            Item::Use(item) => &item.attrs,
            _ => &[],
        };
        if !self.skips(attributes) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast ImplItem) {
        let attributes: &[Attribute] = match item {
            ImplItem::Const(item) => &item.attrs,
            ImplItem::Fn(item) => &item.attrs,
            _ => &[],
        };
        if !self.skips(attributes) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_ident(&mut self, ident: &'ast Ident) {
        self.push_ident(ident);
    }

    fn visit_lit_str(&mut self, literal: &'ast LitStr) {
        self.literals
            .push((literal.span().start().line, literal.value()));
    }

    fn visit_macro(&mut self, macro_call: &'ast Macro) {
        self.scan_tokens(macro_call.tokens.clone());
    }
}

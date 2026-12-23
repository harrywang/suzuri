// Copyright (c) 2026 RAYA Christian
// SPDX-License-Identifier: MIT
//
// This file is part of echan, a headless Apache ECharts 6.0.0 renderer.

//! Pandoc fenced-div attribute grammar.
//!
//! The body of `::: { .echarts .wide #c1 width=640 }` is a whitespace-separated
//! token list: `.class`, `#id`, and `key=value` (double-quoted, single-quoted,
//! or bare). Any other bare word is a class, matching Pandoc's lenient reading
//! of `{.echarts}`. Values are kept in a [`BTreeMap`] so iteration order is
//! deterministic.

use std::collections::BTreeMap;

/// Parsed attributes of a Pandoc fenced div.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attributes {
    classes: Vec<String>,
    id: Option<String>,
    values: BTreeMap<String, String>,
}

/// A malformed attribute string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeError {
    /// Byte offset in the attribute string.
    pub offset: usize,
    pub message: &'static str,
}

impl Attributes {
    /// Parses the attribute body of a div's `{...}` header.
    ///
    /// An empty string is a valid, empty attribute set. The only malformed
    /// input is an unterminated quoted value; its error offset is the byte
    /// position of the unmatched opening quote.
    pub fn parse(input: &str) -> Result<Self, AttributeError> {
        let mut attrs = Self::default();
        let mut scanner = Scanner { input, position: 0 };

        loop {
            scanner.skip_whitespace();
            let Some(first) = scanner.peek() else {
                break;
            };
            match first {
                '.' => {
                    scanner.bump();
                    let class = scanner.take_bare();
                    if !class.is_empty() {
                        attrs.classes.push(class.to_owned());
                    }
                }
                '#' => {
                    scanner.bump();
                    let id = scanner.take_bare();
                    if !id.is_empty() {
                        attrs.id = Some(id.to_owned());
                    }
                }
                _ => {
                    let key = scanner.take_key();
                    match scanner.peek() {
                        // `key=value` with a double- or single-quoted value.
                        Some('=') if !key.is_empty() => {
                            scanner.bump();
                            match scanner.peek() {
                                Some(quote @ ('"' | '\'')) => {
                                    let quote_offset = scanner.position;
                                    scanner.bump();
                                    let start = scanner.position;
                                    while let Some(c) = scanner.peek() {
                                        if c == quote {
                                            break;
                                        }
                                        scanner.bump();
                                    }
                                    if scanner.peek() != Some(quote) {
                                        return Err(AttributeError {
                                            offset: quote_offset,
                                            message: "unterminated quoted attribute value",
                                        });
                                    }
                                    let value = &input[start..scanner.position];
                                    scanner.bump();
                                    attrs.values.insert(key.to_owned(), value.to_owned());
                                }
                                // `key=value` with a bare value.
                                _ => {
                                    let value = scanner.take_bare();
                                    attrs.values.insert(key.to_owned(), value.to_owned());
                                }
                            }
                        }
                        // A stray `=` without a key: skip the token.
                        Some('=') => {
                            scanner.bump();
                            scanner.take_bare();
                        }
                        // A bare word is a class.
                        _ if !key.is_empty() => attrs.classes.push(key.to_owned()),
                        _ => {
                            // Guarantee progress for a token that matched nothing.
                            scanner.bump();
                        }
                    }
                }
            }
        }

        Ok(attrs)
    }

    /// Whether `class` appears in the attribute list.
    pub fn has_class(&self, class: &str) -> bool {
        self.classes.iter().any(|candidate| candidate == class)
    }

    /// Classes in declaration order.
    pub fn classes(&self) -> &[String] {
        &self.classes
    }

    /// The `#id` value, when present.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// The value of `key`, when present.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Key/value pairs in deterministic key order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> + '_ {
        self.values
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }
}

/// Byte cursor over the attribute string.
struct Scanner<'a> {
    input: &'a str,
    position: usize,
}

impl<'a> Scanner<'a> {
    fn peek(&self) -> Option<char> {
        self.input[self.position..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.position += c.len_utf8();
        Some(c)
    }

    fn skip_whitespace(&mut self) {
        while let Some(c) = self.peek() {
            if !c.is_whitespace() {
                break;
            }
            self.bump();
        }
    }

    /// Consumes a run of characters up to the next whitespace.
    fn take_bare(&mut self) -> &'a str {
        self.take_until(char::is_whitespace)
    }

    /// Consumes a run of characters up to whitespace or `=`.
    fn take_key(&mut self) -> &'a str {
        self.take_until(|c| c.is_whitespace() || c == '=')
    }

    fn take_until(&mut self, stop: impl Fn(char) -> bool) -> &'a str {
        let start = self.position;
        while let Some(c) = self.peek() {
            if stop(c) {
                break;
            }
            self.bump();
        }
        &self.input[start..self.position]
    }
}

#[cfg(test)]
mod tests {
    use super::Attributes;

    #[test]
    fn parses_classes_id_and_key_values() {
        let attrs = Attributes::parse(
            r#".echarts .wide #c1 external="./a b.json" width=640 height="500px""#,
        )
        .expect("attributes");
        assert!(attrs.has_class("echarts"));
        assert!(attrs.has_class("wide"));
        assert_eq!(attrs.id(), Some("c1"));
        assert_eq!(attrs.get("external"), Some("./a b.json"));
        assert_eq!(attrs.get("width"), Some("640"));
        assert_eq!(attrs.get("height"), Some("500px"));
    }

    #[test]
    fn accepts_single_quotes_and_bare_values() {
        let attrs =
            Attributes::parse("echarts modes='S11_polar,S12_polar' freq=all").expect("attributes");
        assert_eq!(attrs.get("modes"), Some("S11_polar,S12_polar"));
        assert_eq!(attrs.get("freq"), Some("all"));
    }

    #[test]
    fn reports_unterminated_quotes() {
        let error = Attributes::parse(r#"echarts external="./a.json"#).expect_err("unterminated");
        assert_eq!(error.offset, 17);
    }

    #[test]
    fn iterates_key_values_in_sorted_order() {
        let attrs = Attributes::parse("width=1 external=x height=2").expect("attributes");
        let pairs: Vec<(&str, &str)> = attrs.iter().collect();
        assert_eq!(
            pairs,
            vec![("external", "x"), ("height", "2"), ("width", "1")]
        );
    }

    #[test]
    fn accepts_an_empty_attribute_string() {
        let attrs = Attributes::parse("").expect("empty attributes");
        assert!(!attrs.has_class("echarts"));
        assert_eq!(attrs.id(), None);
        assert_eq!(attrs.get("external"), None);
        assert_eq!(attrs.iter().count(), 0);
    }
}

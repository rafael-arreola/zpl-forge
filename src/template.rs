//! Template variables, conditional predicates, diagnostics, and pre-compiled template strings.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::{ZplError, ZplResult};

/// Zero-copy variable lookup trait for template substitution (`{{var}}`) and `^IFC` conditions.
pub trait VariableResolver {
    /// Returns the replacement value for `key`, or `None` if absent.
    fn get(&self, key: &str) -> Option<&str>;
}

impl<T: VariableResolver + ?Sized> VariableResolver for &T {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        (**self).get(key)
    }
}

impl VariableResolver for HashMap<String, String> {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        HashMap::get(self, key).map(String::as_str)
    }
}

impl VariableResolver for HashMap<&str, &str> {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        HashMap::get(self, key).copied()
    }
}

impl VariableResolver for BTreeMap<String, String> {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        BTreeMap::get(self, key).map(String::as_str)
    }
}

impl VariableResolver for BTreeMap<&str, &str> {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        BTreeMap::get(self, key).copied()
    }
}

impl VariableResolver for [(&str, &str)] {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        self.iter()
            .find_map(|&(k, v)| if k == key { Some(v) } else { None })
    }
}

impl<const N: usize> VariableResolver for [(&str, &str); N] {
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        VariableResolver::get(self.as_slice(), key)
    }
}

impl VariableResolver for () {
    #[inline]
    fn get(&self, _key: &str) -> Option<&str> {
        None
    }
}

/// Adapter turning a closure `Fn(&str) -> Option<&'static str>` into a [`VariableResolver`].
///
/// For lookups borrowing non-`'static` state, implement [`VariableResolver`] directly on a struct.
pub struct FnResolver<F>(pub F);

impl<F> VariableResolver for FnResolver<F>
where
    F: Fn(&str) -> Option<&'static str>,
{
    #[inline]
    fn get(&self, key: &str) -> Option<&str> {
        (self.0)(key)
    }
}

/// Policy controlling how missing `{{var}}` placeholders are handled during rendering/export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MissingVariablePolicy {
    /// Leave the original `{{var}}` placeholder verbatim (default).
    #[default]
    KeepLiteral,
    /// Replace missing placeholders with an empty string.
    Empty,
    /// Return [`crate::ZplError::InstructionError`] when a placeholder is missing.
    Error,
}

/// Compiled predicate for `^IFC` conditional fields.
///
/// Evaluation rules:
/// - `Eq`: `variables.get(var) == Some(expected)` (`^IFCvar,expected`, `^IFCvar==expected`, `^IFCvar,==expected`).
/// - `NotEq`: `variables.get(var) != Some(expected)` (`^IFCvar!=expected`, `^IFCvar,!=expected`).
/// - `Truthy`: `variables.get(var)` is `Some(v)` and `!v.trim().is_empty()` (`^IFCvar,`).
/// - `Falsy`: `variables.get(var)` is `None` or `v.trim().is_empty()` (`^IFC!var,`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IfPredicate {
    /// Equality match (`var == expected`).
    Eq { var: String, expected: String },
    /// Inequality match (`var != expected`).
    NotEq { var: String, expected: String },
    /// Truthy check (present and non-empty after trim).
    Truthy { var: String },
    /// Negated check (missing or empty after trim).
    Falsy { var: String },
}

impl IfPredicate {
    /// Parses an `^IFC` `(variable, value)` pair into a structured predicate.
    ///
    /// Supports both legacy `^IFCvar,expected` and extended forms:
    /// - `^IFCvar==expected` (or `^IFCvar,==expected`)
    /// - `^IFCvar!=expected` (or `^IFCvar,!=expected`)
    /// - `^IFCvar` / `^IFCvar,` (truthy: non-empty after trim)
    /// - `^IFC!var` / `^IFC!var,` (falsy: missing or empty after trim)
    pub fn from_parts(variable: &str, value: &str) -> Self {
        let var = variable.trim();
        let val = value.trim();

        if val.is_empty() {
            if let Some((lhs, rhs)) = var.split_once("!=") {
                return Self::NotEq {
                    var: lhs.trim().to_owned(),
                    expected: rhs.trim().to_owned(),
                };
            }
            if let Some((lhs, rhs)) = var.split_once("==") {
                return Self::Eq {
                    var: lhs.trim().to_owned(),
                    expected: rhs.trim().to_owned(),
                };
            }
            if let Some(neg) = var.strip_prefix('!') {
                return Self::Falsy {
                    var: neg.trim().to_owned(),
                };
            }
            return Self::Truthy {
                var: var.to_owned(),
            };
        }

        if let Some(expected) = val.strip_prefix("!=") {
            return Self::NotEq {
                var: var.to_owned(),
                expected: expected.trim().to_owned(),
            };
        }
        if let Some(expected) = val.strip_prefix("==") {
            return Self::Eq {
                var: var.to_owned(),
                expected: expected.trim().to_owned(),
            };
        }

        Self::Eq {
            var: var.to_owned(),
            expected: val.to_owned(),
        }
    }

    /// Returns the variable name referenced by this predicate.
    pub fn variable(&self) -> &str {
        match self {
            Self::Eq { var, .. }
            | Self::NotEq { var, .. }
            | Self::Truthy { var }
            | Self::Falsy { var } => var,
        }
    }

    /// Evaluates this predicate against `variables`.
    pub fn matches<V: VariableResolver + ?Sized>(&self, variables: &V) -> bool {
        match self {
            Self::Eq { var, expected } => variables.get(var) == Some(expected.as_str()),
            Self::NotEq { var, expected } => variables.get(var) != Some(expected.as_str()),
            Self::Truthy { var } => variables.get(var).is_some_and(|v| !v.trim().is_empty()),
            Self::Falsy { var } => variables.get(var).is_none_or(|v| v.trim().is_empty()),
        }
    }
}

/// Severity level for a [`ZplDiagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DiagnosticSeverity {
    /// Informational notice (e.g., custom extension command in use).
    Info,
    /// Potential issue (e.g., unsupported command or out-of-bounds element).
    Warning,
}

/// Classification of a [`ZplDiagnostic`] emitted by `ZplEngine::diagnostics`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DiagnosticKind {
    /// Command not natively recognized by the parser/engine.
    UnsupportedCommand,
    /// Rendered element lies outside the configured label dimensions.
    OutOfBounds,
    /// `zpl-forge` custom extension command (`^GIC`, `^GTC`, `^GLC`, `^IFC`).
    CustomExtension,
}

/// Non-fatal diagnostic emitted when inspecting a parsed ZPL label.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ZplDiagnostic {
    /// Diagnostic severity.
    pub severity: DiagnosticSeverity,
    /// Diagnostic category.
    pub kind: DiagnosticKind,
    /// Human-readable description.
    pub message: String,
}

/// One pre-parsed segment of a template string containing `{{var}}` placeholders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TemplatePart {
    Literal(String),
    Var(String),
}

/// Pre-compiled template string with a zero-scan, zero-allocation fast path for static text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TemplateString {
    /// No `{{...}}` placeholders; backed by `Arc<str>` for cheap sharing.
    Static(Arc<str>),
    /// Pre-parsed sequence of literal and variable segments.
    Compiled(Vec<TemplatePart>),
}

impl TemplateString {
    /// Compiles `raw` once into either `Static` (zero-scan fast path) or `Compiled` segments.
    pub fn compile(raw: &str) -> Self {
        if !raw.contains("{{") {
            return Self::Static(Arc::from(raw));
        }

        let mut parts: Vec<TemplatePart> = Vec::new();
        let mut last_pos = 0;
        let mut cursor = 0;
        let mut found_var = false;

        while let Some(start_offset) = raw[cursor..].find("{{") {
            let start = cursor + start_offset;
            if let Some(end_offset) = raw[start + 2..].find("}}") {
                let end = start + 2 + end_offset;
                let key = &raw[start + 2..end];
                if start > last_pos {
                    parts.push(TemplatePart::Literal(raw[last_pos..start].to_owned()));
                }
                parts.push(TemplatePart::Var(key.to_owned()));
                found_var = true;
                last_pos = end + 2;
                cursor = last_pos;
                continue;
            }
            cursor = start + 2;
        }

        if !found_var {
            return Self::Static(Arc::from(raw));
        }
        if last_pos < raw.len() {
            parts.push(TemplatePart::Literal(raw[last_pos..].to_owned()));
        }
        Self::Compiled(parts)
    }

    /// Resolves this template against `variables` using `policy`.
    ///
    /// Static templates return `Cow::Borrowed` with zero scanning and zero allocation.
    pub fn resolve<'a, V: VariableResolver + ?Sized>(
        &'a self,
        variables: &V,
        policy: MissingVariablePolicy,
    ) -> ZplResult<Cow<'a, str>> {
        match self {
            Self::Static(s) => Ok(Cow::Borrowed(s)),
            Self::Compiled(parts) => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        TemplatePart::Literal(lit) => out.push_str(lit),
                        TemplatePart::Var(key) => match variables.get(key) {
                            Some(val) => out.push_str(val),
                            None => match policy {
                                MissingVariablePolicy::KeepLiteral => {
                                    out.push_str("{{");
                                    out.push_str(key);
                                    out.push_str("}}");
                                }
                                MissingVariablePolicy::Empty => {}
                                MissingVariablePolicy::Error => {
                                    return Err(ZplError::InstructionError(format!(
                                        "Missing template variable: {key}"
                                    )));
                                }
                            },
                        },
                    }
                }
                Ok(Cow::Owned(out))
            }
        }
    }

    /// Returns `true` when this template contains no `{{var}}` placeholders.
    #[cfg(test)]
    #[inline]
    pub fn is_static(&self) -> bool {
        matches!(self, Self::Static(_))
    }

    /// Returns the raw text if this template is static.
    #[cfg(test)]
    #[inline]
    pub fn as_static(&self) -> Option<&str> {
        match self {
            Self::Static(s) => Some(s),
            Self::Compiled(_) => None,
        }
    }

    /// Iterates over variable names referenced by this template in order of appearance.
    pub fn raw_variables(&self) -> impl Iterator<Item = &str> {
        let slice: &[TemplatePart] = match self {
            Self::Static(_) => &[],
            Self::Compiled(parts) => parts.as_slice(),
        };
        slice.iter().filter_map(|p| match p {
            TemplatePart::Var(key) => Some(key.as_str()),
            TemplatePart::Literal(_) => None,
        })
    }
}

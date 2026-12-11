//! Resolução de `{{ variáveis }}`.
//!
//! Ordem de precedência, da mais forte para a mais fraca: request, pastas
//! (da mais próxima para a raiz), ambiente ativo, ambiente base, globais.
//! O chamador monta um [`Scope`] empilhando as camadas nessa ordem.

use std::collections::HashMap;

use thiserror::Error;

use crate::model::Variable;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum VarError {
    #[error("variável não definida: {0}")]
    Undefined(String),
    #[error("referência circular envolvendo: {0}")]
    Cycle(String),
    #[error("`{{{{` sem `}}}}` correspondente na posição {0}")]
    Unclosed(usize),
    #[error("parâmetro de path sem valor: :{0}")]
    MissingPathParam(String),
    #[error("JSON inválido em {0}")]
    InvalidJson(String),
}

/// Camadas de variáveis; a primeira camada vence.
#[derive(Debug, Default, Clone)]
pub struct Scope {
    layers: Vec<HashMap<String, String>>,
}

impl Scope {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acrescenta uma camada mais fraca que as já existentes.
    pub fn push_layer<'a>(&mut self, vars: impl IntoIterator<Item = &'a Variable>) -> &mut Self {
        let layer = vars
            .into_iter()
            .filter(|v| v.enabled)
            .map(|v| (v.key.clone(), v.value.clone()))
            .collect();
        self.layers.push(layer);
        self
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.layers
            .iter()
            .find_map(|l| l.get(key).map(String::as_str))
    }
}

/// Substitui `{{ nome }}` no texto. Valores podem referenciar outras variáveis.
pub fn interpolate(input: &str, scope: &Scope) -> Result<String, VarError> {
    let mut stack = Vec::new();
    expand(input, scope, &mut stack)
}

const MAX_DEPTH: usize = 32;

fn expand(input: &str, scope: &Scope, stack: &mut Vec<String>) -> Result<String, VarError> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut offset = 0;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find("}}").ok_or(VarError::Unclosed(offset + start))?;
        let name = after[..end].trim();
        if stack.iter().any(|s| s == name) || stack.len() >= MAX_DEPTH {
            return Err(VarError::Cycle(name.to_string()));
        }
        let raw = scope
            .get(name)
            .ok_or_else(|| VarError::Undefined(name.to_string()))?;
        stack.push(name.to_string());
        out.push_str(&expand(raw, scope, stack)?);
        stack.pop();
        let consumed = start + 2 + end + 2;
        offset += consumed;
        rest = &rest[consumed..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn var(k: &str, v: &str) -> Variable {
        Variable {
            key: k.into(),
            value: v.into(),
            secret: false,
            enabled: true,
        }
    }

    #[test]
    fn replaces_variables_with_and_without_spaces() {
        let mut s = Scope::new();
        s.push_layer(&[var("host", "api.exemplo.com"), var("v", "2")]);
        assert_eq!(
            interpolate("https://{{ host }}/v{{v}}/users", &s).unwrap(),
            "https://api.exemplo.com/v2/users"
        );
    }

    #[test]
    fn first_layer_wins() {
        let mut s = Scope::new();
        s.push_layer(&[var("host", "staging")]);
        s.push_layer(&[var("host", "base")]);
        assert_eq!(interpolate("{{host}}", &s).unwrap(), "staging");
    }

    #[test]
    fn disabled_variables_are_ignored() {
        let mut off = var("host", "off");
        off.enabled = false;
        let mut s = Scope::new();
        s.push_layer(&[off]);
        s.push_layer(&[var("host", "on")]);
        assert_eq!(interpolate("{{host}}", &s).unwrap(), "on");
    }

    #[test]
    fn nested_references_resolve() {
        let mut s = Scope::new();
        s.push_layer(&[var("base", "https://{{host}}"), var("host", "x.dev")]);
        assert_eq!(interpolate("{{base}}/a", &s).unwrap(), "https://x.dev/a");
    }

    #[test]
    fn errors_are_reported() {
        let mut s = Scope::new();
        s.push_layer(&[var("a", "{{b}}"), var("b", "{{a}}")]);
        assert_eq!(interpolate("{{a}}", &s), Err(VarError::Cycle("a".into())));
        assert_eq!(
            interpolate("{{nope}}", &s),
            Err(VarError::Undefined("nope".into()))
        );
        assert_eq!(interpolate("x {{a", &s), Err(VarError::Unclosed(2)));
    }

    #[test]
    fn text_without_variables_is_unchanged() {
        assert_eq!(
            interpolate("plain text", &Scope::new()).unwrap(),
            "plain text"
        );
    }
}

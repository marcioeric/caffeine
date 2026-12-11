//! Importação de coleções de outros clientes HTTP para o modelo do Caffeine.
//!
//! [`import`] reconhece o formato sozinho: Insomnia v4 (JSON), Insomnia v5
//! (YAML), Postman v2.0/v2.1 ou um comando cURL. O resultado é uma árvore
//! solta ([`Imported`]); quem chama decide onde ela entra no workspace.

mod curl;
mod insomnia;
mod postman;
mod util;

use caffeine_core::{Environment, Folder, Request, Variable};
use thiserror::Error;

pub use curl::{looks_like_curl, parse_curl};

/// De onde veio a importação.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Curl,
    Postman,
    InsomniaV4,
    InsomniaV5,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Curl => "cURL",
            Source::Postman => "Postman",
            Source::InsomniaV4 => "Insomnia (v4)",
            Source::InsomniaV5 => "Insomnia (v5)",
        }
    }
}

/// O que foi lido. Pastas e requests de primeiro nível têm `parent: None`.
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    pub source: Source,
    /// Nome da coleção, quando o formato tem um.
    pub name: Option<String>,
    pub folders: Vec<Folder>,
    pub requests: Vec<Request>,
    /// Variáveis da coleção (Postman) ou do ambiente base (Insomnia).
    pub variables: Vec<Variable>,
    /// Ambientes extras (sub-ambientes do Insomnia).
    pub environments: Vec<Environment>,
    /// Coisas que não puderam ser trazidas como estavam.
    pub warnings: Vec<String>,
}

#[derive(Debug, Error, PartialEq)]
pub enum ImportError {
    #[error("formato não reconhecido: esperava Insomnia, Postman ou um comando cURL")]
    Unknown,
    #[error("arquivo inválido: {0}")]
    Invalid(String),
    #[error("comando cURL inválido: {0}")]
    Curl(String),
}

/// Lê um export do Insomnia, uma coleção do Postman ou um comando cURL.
pub fn import(text: &str) -> Result<Imported, ImportError> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if curl::looks_like_curl(trimmed) {
        let request = parse_curl(trimmed)?;
        return Ok(Imported {
            source: Source::Curl,
            name: None,
            folders: vec![],
            requests: vec![request],
            variables: vec![],
            environments: vec![],
            warnings: vec![],
        });
    }
    if trimmed.starts_with('{') {
        let value: serde_json::Value =
            serde_json::from_str(trimmed).map_err(|e| ImportError::Invalid(e.to_string()))?;
        if postman::matches(&value) {
            return postman::import(&value);
        }
        if insomnia::matches_v4(&value) {
            return insomnia::import_v4(&value);
        }
        return Err(ImportError::Unknown);
    }
    if let Ok(value) = serde_yaml_ng::from_str::<serde_json::Value>(trimmed) {
        if insomnia::matches_v5(&value) {
            return insomnia::import_v5(&value);
        }
        // O Insomnia também exporta v4 em YAML.
        if insomnia::matches_v4(&value) {
            return insomnia::import_v4(&value);
        }
    }
    Err(ImportError::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_input() {
        assert_eq!(import("olá"), Err(ImportError::Unknown));
        assert_eq!(import("{\"a\": 1}"), Err(ImportError::Unknown));
    }

    #[test]
    fn detects_curl() {
        let got = import("curl https://api.x/y").unwrap();
        assert_eq!(got.source, Source::Curl);
        assert_eq!(got.requests[0].url, "https://api.x/y");
    }
}

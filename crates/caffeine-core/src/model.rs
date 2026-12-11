use serde::{Deserialize, Serialize};
use ulid::Ulid;

/// Identificador estável de qualquer entidade (ULID).
pub type Id = Ulid;

/// Chave de ordenação fracionária: permite reordenar sem reescrever irmãos.
pub type OrderKey = String;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: Id,
    pub name: String,
    /// Versão do formato em disco, para migrações.
    pub format_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub id: Id,
    pub parent: Option<Id>,
    pub order: OrderKey,
    pub name: String,
    #[serde(default)]
    pub headers: Vec<KeyValue>,
    #[serde(default)]
    pub auth: Auth,
    #[serde(default)]
    pub variables: Vec<Variable>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: Id,
    pub parent: Option<Id>,
    pub order: OrderKey,
    pub name: String,
    pub method: Method,
    pub url: String,
    /// Valores dos parâmetros de path (`/clientes/:uid`), por nome.
    #[serde(default)]
    pub path_params: Vec<KeyValue>,
    #[serde(default)]
    pub query: Vec<KeyValue>,
    #[serde(default)]
    pub headers: Vec<KeyValue>,
    #[serde(default)]
    pub body: Body,
    #[serde(default)]
    pub auth: Auth,
    /// HTTP (padrão), WebSocket ou gRPC.
    #[serde(default, skip_serializing_if = "Protocol::is_http")]
    pub protocol: Protocol,
    /// Configuração de gRPC (só quando `protocol` é gRPC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grpc: Option<GrpcConfig>,
}

/// Protocolo de uma request. Em WebSocket e gRPC o `body` guarda a
/// mensagem a enviar (texto ou JSON).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Http,
    #[serde(rename = "websocket")]
    WebSocket,
    Grpc,
}

impl Protocol {
    pub fn is_http(&self) -> bool {
        *self == Protocol::Http
    }
}

/// Onde achar o schema e qual método chamar numa request gRPC.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GrpcConfig {
    /// Arquivo `.proto`. Sem ele, o schema vem da reflection do servidor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proto: Option<String>,
    /// Método completo, como `pacote.Servico/Metodo`.
    #[serde(default)]
    pub method: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Body {
    #[default]
    None,
    Json {
        text: String,
    },
    Raw {
        text: String,
        content_type: String,
    },
    Form {
        fields: Vec<KeyValue>,
    },
    Multipart {
        fields: Vec<MultipartField>,
    },
    File {
        path: String,
    },
    /// GraphQL: enviado como POST JSON `{"query", "variables"}`.
    Graphql {
        query: String,
        /// JSON das variáveis (vazio = sem variáveis).
        #[serde(default)]
        variables: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultipartField {
    pub name: String,
    #[serde(flatten)]
    pub value: MultipartValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MultipartValue {
    Text { value: String },
    File { path: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Auth {
    /// Usa a autenticação da pasta pai (padrão).
    #[default]
    Inherit,
    None,
    Bearer {
        token: String,
    },
    Basic {
        username: String,
        password: String,
    },
    ApiKey {
        key: String,
        value: String,
        location: ApiKeyLocation,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKeyLocation {
    Header,
    Query,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    pub id: Id,
    pub name: String,
    /// O ambiente base vale para todos; os outros sobrescrevem.
    #[serde(default)]
    pub is_base: bool,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub variables: Vec<Variable>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variable {
    pub key: String,
    /// Para variáveis secretas este campo fica vazio em disco:
    /// o valor real mora no cofre do sistema.
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_serializes_with_type_tag() {
        let body = Body::Json { text: "{}".into() };
        let json = serde_json::to_string(&body).unwrap();
        assert_eq!(json, r#"{"type":"json","text":"{}"}"#);
    }

    #[test]
    fn auth_defaults_to_inherit() {
        assert_eq!(Auth::default(), Auth::Inherit);
    }
}

//! Transforma uma [`Request`] do modelo numa request pronta para enviar:
//! variáveis substituídas, itens desativados removidos e autenticação aplicada.

use crate::model::{ApiKeyLocation, Auth, Body, KeyValue, Method, MultipartValue, Request};
use crate::vars::{Scope, VarError, interpolate};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRequest {
    pub method: Method,
    /// URL já com a query anexada.
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: ResolvedBody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedBody {
    None,
    /// Texto com o `Content-Type` sugerido (o header explícito do usuário vence).
    Text {
        text: String,
        content_type: String,
    },
    Form(Vec<(String, String)>),
    Multipart(Vec<ResolvedPart>),
    File {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedPart {
    Text { name: String, value: String },
    File { name: String, path: String },
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
            Method::Head => "HEAD",
            Method::Options => "OPTIONS",
        }
    }

    pub const ALL: [Method; 7] = [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
        Method::Head,
        Method::Options,
    ];
}

/// Resolve a request. `inherited_auth` é a autenticação efetiva da pasta pai,
/// usada quando a request está em [`Auth::Inherit`].
pub fn resolve(
    req: &Request,
    scope: &Scope,
    inherited_auth: &Auth,
) -> Result<ResolvedRequest, VarError> {
    let i = |s: &str| interpolate(s, scope);
    let pairs = |kvs: &[KeyValue]| -> Result<Vec<(String, String)>, VarError> {
        kvs.iter()
            .filter(|kv| kv.enabled && !kv.key.trim().is_empty())
            .map(|kv| Ok((i(&kv.key)?, i(&kv.value)?)))
            .collect()
    };

    let mut url = i(req.url.trim())?;
    if !url.is_empty() && !url.contains("://") {
        url = format!("http://{url}");
    }
    let path_values = pairs(&req.path_params)?;
    url = apply_path_params(&url, &path_values)?;
    let mut query = pairs(&req.query)?;
    let mut headers = pairs(&req.headers)?;

    let auth = match &req.auth {
        Auth::Inherit => inherited_auth,
        other => other,
    };
    match auth {
        Auth::Inherit | Auth::None => {}
        Auth::Bearer { token } => {
            headers.push(("Authorization".into(), format!("Bearer {}", i(token)?)));
        }
        Auth::Basic { username, password } => {
            let raw = format!("{}:{}", i(username)?, i(password)?);
            headers.push((
                "Authorization".into(),
                format!("Basic {}", base64(raw.as_bytes())),
            ));
        }
        Auth::ApiKey {
            key,
            value,
            location,
        } => {
            let pair = (i(key)?, i(value)?);
            match location {
                ApiKeyLocation::Header => headers.push(pair),
                ApiKeyLocation::Query => query.push(pair),
            }
        }
    }

    if !query.is_empty() {
        let encoded: Vec<String> = query
            .iter()
            .map(|(k, v)| format!("{}={}", encode_component(k), encode_component(v)))
            .collect();
        let sep = if url.contains('?') { '&' } else { '?' };
        url = format!("{url}{sep}{}", encoded.join("&"));
    }

    let body = match &req.body {
        Body::None => ResolvedBody::None,
        Body::Json { text } => ResolvedBody::Text {
            text: i(text)?,
            content_type: "application/json".into(),
        },
        Body::Raw { text, content_type } => ResolvedBody::Text {
            text: i(text)?,
            content_type: content_type.clone(),
        },
        Body::Form { fields } => ResolvedBody::Form(pairs(fields)?),
        Body::Multipart { fields } => ResolvedBody::Multipart(
            fields
                .iter()
                .map(|f| {
                    Ok(match &f.value {
                        MultipartValue::Text { value } => ResolvedPart::Text {
                            name: i(&f.name)?,
                            value: i(value)?,
                        },
                        MultipartValue::File { path } => ResolvedPart::File {
                            name: i(&f.name)?,
                            path: i(path)?,
                        },
                    })
                })
                .collect::<Result<_, VarError>>()?,
        ),
        Body::File { path } => ResolvedBody::File { path: i(path)? },
        Body::Graphql { query, variables } => {
            let vars_text = i(variables)?;
            let vars = if vars_text.trim().is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::from_str(&vars_text)
                    .map_err(|e| VarError::InvalidJson(format!("variables do GraphQL: {e}")))?
            };
            let mut payload = serde_json::json!({ "query": i(query)? });
            if !vars.is_null() {
                payload["variables"] = vars;
            }
            ResolvedBody::Text {
                text: payload.to_string(),
                content_type: "application/json".into(),
            }
        }
    };

    Ok(ResolvedRequest {
        method: req.method,
        url,
        headers,
        body,
    })
}

/// Onde começa o path da URL (depois de `esquema://host:porta`).
fn path_start(url: &str) -> usize {
    let after_scheme = url.find("://").map(|i| i + 3).unwrap_or(0);
    url[after_scheme..]
        .find(['/', '?', '#'])
        .map(|i| after_scheme + i)
        .unwrap_or(url.len())
}

/// Fim do path (antes de `?` ou `#`).
fn path_end(url: &str, start: usize) -> usize {
    url[start..]
        .find(['?', '#'])
        .map(|i| start + i)
        .unwrap_or(url.len())
}

fn is_param_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Nomes dos parâmetros de path na ordem em que aparecem, sem repetir.
/// `https://api.com:8080/clientes/:uid/pedidos/:pid` → `["uid", "pid"]`.
pub fn path_param_names(url: &str) -> Vec<String> {
    let start = path_start(url);
    let end = path_end(url, start);
    let mut names: Vec<String> = Vec::new();
    for segment in url[start..end].split('/') {
        if let Some(name) = segment.strip_prefix(':')
            && !name.is_empty()
            && name.chars().all(is_param_char)
            && !names.iter().any(|n| n == name)
        {
            names.push(name.to_string());
        }
    }
    names
}

/// Troca cada segmento `:nome` do path pelo valor codificado.
fn apply_path_params(url: &str, values: &[(String, String)]) -> Result<String, VarError> {
    let start = path_start(url);
    let end = path_end(url, start);
    let mut path = Vec::new();
    for segment in url[start..end].split('/') {
        match segment.strip_prefix(':') {
            Some(name) if !name.is_empty() && name.chars().all(is_param_char) => {
                let (_, v) = values
                    .iter()
                    .find(|(k, v)| k == name && !v.is_empty())
                    .ok_or_else(|| VarError::MissingPathParam(name.to_string()))?;
                path.push(encode_component(v));
            }
            _ => path.push(segment.to_string()),
        }
    }
    Ok(format!(
        "{}{}{}",
        &url[..start],
        path.join("/"),
        &url[end..]
    ))
}

fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (k, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if k <= chunk.len() {
                out.push(T[((n >> shift) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Variable;
    use ulid::Ulid;

    fn kv(k: &str, v: &str) -> KeyValue {
        KeyValue {
            key: k.into(),
            value: v.into(),
            enabled: true,
        }
    }

    fn request() -> Request {
        Request {
            protocol: Default::default(),
            grpc: None,
            id: Ulid::nil(),
            parent: None,
            order: "a".into(),
            name: "r".into(),
            method: Method::Post,
            url: "{{host}}/users".into(),
            path_params: vec![],
            query: vec![
                kv("q", "a b&c"),
                KeyValue {
                    enabled: false,
                    ..kv("off", "1")
                },
            ],
            headers: vec![kv("X-Env", "{{env}}")],
            body: Body::Json {
                text: r#"{"env":"{{env}}"}"#.into(),
            },
            auth: Auth::Inherit,
        }
    }

    #[test]
    fn graphql_becomes_json() {
        let mut r = request();
        r.body = Body::Graphql {
            query: "query { user(id: \"{{env}}\") { name } }".into(),
            variables: "{\"n\": 1}".into(),
        };
        let out = resolve(&r, &scope(), &Auth::None).unwrap();
        let ResolvedBody::Text { text, content_type } = out.body else {
            panic!()
        };
        assert_eq!(content_type, "application/json");
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["query"], "query { user(id: \"dev\") { name } }");
        assert_eq!(v["variables"]["n"], 1);
        r.body = Body::Graphql {
            query: "{ a }".into(),
            variables: "{oops".into(),
        };
        assert!(resolve(&r, &scope(), &Auth::None).is_err());
    }

    fn scope() -> Scope {
        let mut s = Scope::new();
        let v = |k: &str, val: &str| Variable {
            key: k.into(),
            value: val.into(),
            secret: false,
            enabled: true,
        };
        s.push_layer(&[
            v("host", "localhost:3000"),
            v("env", "dev"),
            v("tok", "abc"),
        ]);
        s
    }

    #[test]
    fn resolves_url_query_headers_and_body() {
        let r = resolve(&request(), &scope(), &Auth::None).unwrap();
        assert_eq!(r.url, "http://localhost:3000/users?q=a%20b%26c");
        assert_eq!(r.headers, vec![("X-Env".into(), "dev".into())]);
        assert_eq!(
            r.body,
            ResolvedBody::Text {
                text: r#"{"env":"dev"}"#.into(),
                content_type: "application/json".into()
            }
        );
    }

    #[test]
    fn inherits_bearer_auth_from_parent() {
        let parent = Auth::Bearer {
            token: "{{tok}}".into(),
        };
        let r = resolve(&request(), &scope(), &parent).unwrap();
        assert!(
            r.headers
                .contains(&("Authorization".into(), "Bearer abc".into()))
        );
    }

    #[test]
    fn basic_auth_is_base64_encoded() {
        let mut req = request();
        req.auth = Auth::Basic {
            username: "Aladdin".into(),
            password: "open sesame".into(),
        };
        let r = resolve(&req, &scope(), &Auth::None).unwrap();
        assert!(r.headers.contains(&(
            "Authorization".into(),
            "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==".into()
        )));
    }

    #[test]
    fn finds_path_param_names_but_not_ports() {
        assert_eq!(
            path_param_names("https://api.com:8080/clientes/:uid/pedidos/:pid?x=:no"),
            vec!["uid", "pid"]
        );
        assert_eq!(path_param_names("url.com.br/clientes/:uid"), vec!["uid"]);
        assert!(path_param_names("localhost:3000/a").is_empty());
        assert_eq!(path_param_names("/a/:id/b/:id"), vec!["id"]);
    }

    #[test]
    fn replaces_path_params_with_encoded_values() {
        let mut req = request();
        req.url = "{{host}}/clientes/:uid/pedidos/:pid".into();
        req.path_params = vec![kv("uid", "42"), kv("pid", "a b")];
        let r = resolve(&req, &scope(), &Auth::None).unwrap();
        assert_eq!(
            r.url,
            "http://localhost:3000/clientes/42/pedidos/a%20b?q=a%20b%26c"
        );
    }

    #[test]
    fn path_param_values_can_use_variables() {
        let mut req = request();
        req.url = "{{host}}/clientes/:uid".into();
        req.path_params = vec![kv("uid", "{{env}}")];
        let r = resolve(&req, &scope(), &Auth::None).unwrap();
        assert!(r.url.starts_with("http://localhost:3000/clientes/dev"));
    }

    #[test]
    fn missing_path_param_is_an_error() {
        let mut req = request();
        req.url = "{{host}}/clientes/:uid".into();
        assert_eq!(
            resolve(&req, &scope(), &Auth::None),
            Err(VarError::MissingPathParam("uid".into()))
        );
    }

    #[test]
    fn base64_padding() {
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b""), "");
    }
}

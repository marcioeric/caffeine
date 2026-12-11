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
    };

    Ok(ResolvedRequest {
        method: req.method,
        url,
        headers,
        body,
    })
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
            id: Ulid::nil(),
            parent: None,
            order: "a".into(),
            name: "r".into(),
            method: Method::Post,
            url: "{{host}}/users".into(),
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
    fn base64_padding() {
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b""), "");
    }
}

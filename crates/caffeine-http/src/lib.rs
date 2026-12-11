//! Execução de requests HTTP.
//!
//! Recebe uma [`ResolvedRequest`] (variáveis já aplicadas) e devolve a
//! [`Response`] completa, com tempo total e tamanho do corpo.

use std::time::{Duration, Instant};

use caffeine_core::{ResolvedBody, ResolvedPart, ResolvedRequest};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HttpError {
    #[error("URL inválida: {0}")]
    InvalidUrl(String),
    #[error("não foi possível ler o arquivo {path}: {source}")]
    File {
        path: String,
        source: std::io::Error,
    },
    #[error("tempo esgotado")]
    Timeout,
    #[error("falha de conexão: {0}")]
    Connect(String),
    #[error("{0}")]
    Other(String),
}

impl From<reqwest::Error> for HttpError {
    fn from(e: reqwest::Error) -> Self {
        if e.is_timeout() {
            HttpError::Timeout
        } else if e.is_builder() {
            HttpError::InvalidUrl(source_chain(&e))
        } else if e.is_connect() {
            HttpError::Connect(source_chain(&e))
        } else {
            HttpError::Other(source_chain(&e))
        }
    }
}

fn source_chain(e: &dyn std::error::Error) -> String {
    let mut msg = e.to_string();
    let mut cur = e.source();
    while let Some(s) = cur {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        cur = s.source();
    }
    msg
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub http_version: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub elapsed: Duration,
    pub url: String,
}

impl Response {
    pub fn content_type(&self) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.as_str())
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Corpo formatado para leitura: JSON indentado quando for JSON válido.
    pub fn pretty_body(&self) -> String {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&self.body)
            && let Ok(s) = serde_json::to_string_pretty(&v)
        {
            return s;
        }
        self.body_text()
    }

    pub fn is_json(&self) -> bool {
        self.content_type().is_some_and(|c| c.contains("json"))
            || serde_json::from_slice::<serde_json::Value>(&self.body).is_ok()
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub timeout: Option<Duration>,
    pub follow_redirects: bool,
    pub verify_tls: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            timeout: Some(Duration::from_secs(30)),
            follow_redirects: true,
            verify_tls: true,
        }
    }
}

#[derive(Clone)]
pub struct Client {
    inner: reqwest::Client,
}

impl Client {
    pub fn new(settings: &Settings) -> Result<Self, HttpError> {
        let mut b = reqwest::Client::builder()
            .user_agent(concat!("Caffeine/", env!("CARGO_PKG_VERSION")))
            .redirect(if settings.follow_redirects {
                reqwest::redirect::Policy::limited(10)
            } else {
                reqwest::redirect::Policy::none()
            })
            .tls_danger_accept_invalid_certs(!settings.verify_tls);
        if let Some(t) = settings.timeout {
            b = b.timeout(t);
        }
        Ok(Self { inner: b.build()? })
    }

    pub async fn send(&self, req: &ResolvedRequest) -> Result<Response, HttpError> {
        if req.url.trim().is_empty() {
            return Err(HttpError::InvalidUrl("URL vazia".into()));
        }
        let method = reqwest::Method::from_bytes(req.method.as_str().as_bytes())
            .map_err(|e| HttpError::Other(e.to_string()))?;
        let mut rb = self.inner.request(method, &req.url);
        let has_ct = req
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
        for (k, v) in &req.headers {
            rb = rb.header(k, v);
        }
        rb = match &req.body {
            ResolvedBody::None => rb,
            ResolvedBody::Text { text, content_type } => {
                let rb = if has_ct {
                    rb
                } else {
                    rb.header("Content-Type", content_type)
                };
                rb.body(text.clone())
            }
            ResolvedBody::Form(fields) => rb.form(fields),
            ResolvedBody::File { path } => rb.body(read(path).await?),
            ResolvedBody::Multipart(parts) => {
                let mut form = reqwest::multipart::Form::new();
                for p in parts {
                    form = match p {
                        ResolvedPart::Text { name, value } => {
                            form.text(name.clone(), value.clone())
                        }
                        ResolvedPart::File { name, path } => {
                            let file_name = std::path::Path::new(path)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            let part = reqwest::multipart::Part::bytes(read(path).await?)
                                .file_name(file_name);
                            form.part(name.clone(), part)
                        }
                    };
                }
                rb.multipart(form)
            }
        };

        let start = Instant::now();
        let res = rb.send().await?;
        let status = res.status();
        let http_version = format!("{:?}", res.version());
        let url = res.url().to_string();
        let headers = res
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let body = res.bytes().await?.to_vec();
        let elapsed = start.elapsed();

        Ok(Response {
            status: status.as_u16(),
            reason: status.canonical_reason().unwrap_or("").to_string(),
            http_version,
            headers,
            body,
            elapsed,
            url,
        })
    }
}

async fn read(path: &str) -> Result<Vec<u8>, HttpError> {
    tokio::fs::read(path)
        .await
        .map_err(|source| HttpError::File {
            path: path.to_string(),
            source,
        })
}

/// Formata bytes como "1,2 KB".
pub fn human_size(n: usize) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u]).replace('.', ",")
    }
}

/// Formata a duração como "123 ms" ou "1,24 s".
pub fn human_duration(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.2} s", ms / 1000.0).replace('.', ",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::HeaderMap, routing::any};
    use caffeine_core::Method;

    async fn echo(method: axum::http::Method, headers: HeaderMap, body: String) -> String {
        let ct = headers
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_string());
        let auth = headers
            .get("authorization")
            .map(|v| v.to_str().unwrap().to_string());
        serde_json::json!({ "method": method.as_str(), "ct": ct, "auth": auth, "body": body })
            .to_string()
    }

    async fn server() -> String {
        let app = Router::new().route("/echo", any(echo)).route(
            "/redirect",
            any(|| async { axum::response::Redirect::temporary("/echo") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn req(method: Method, url: String, body: ResolvedBody) -> ResolvedRequest {
        ResolvedRequest {
            method,
            url,
            headers: vec![("Authorization".into(), "Bearer x".into())],
            body,
        }
    }

    #[tokio::test]
    async fn sends_json_body_with_content_type() {
        let base = server().await;
        let client = Client::new(&Settings::default()).unwrap();
        let body = ResolvedBody::Text {
            text: "{\"a\":1}".into(),
            content_type: "application/json".into(),
        };
        let res = client
            .send(&req(Method::Post, format!("{base}/echo"), body))
            .await
            .unwrap();
        assert_eq!(res.status, 200);
        let v: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert_eq!(v["method"], "POST");
        assert_eq!(v["ct"], "application/json");
        assert_eq!(v["auth"], "Bearer x");
        assert_eq!(v["body"], "{\"a\":1}");
        assert!(res.is_json());
        assert!(res.pretty_body().contains("\n  \"auth\""));
    }

    #[tokio::test]
    async fn sends_form_body() {
        let base = server().await;
        let client = Client::new(&Settings::default()).unwrap();
        let body = ResolvedBody::Form(vec![("a".into(), "1 2".into())]);
        let res = client
            .send(&req(Method::Put, format!("{base}/echo"), body))
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert_eq!(v["ct"], "application/x-www-form-urlencoded");
        assert_eq!(v["body"], "a=1+2");
    }

    #[tokio::test]
    async fn follows_redirects_by_default_and_not_when_disabled() {
        let base = server().await;
        let r = req(Method::Get, format!("{base}/redirect"), ResolvedBody::None);
        let follow = Client::new(&Settings::default())
            .unwrap()
            .send(&r)
            .await
            .unwrap();
        assert_eq!(follow.status, 200);
        assert!(follow.url.ends_with("/echo"));
        let settings = Settings {
            follow_redirects: false,
            ..Settings::default()
        };
        let stay = Client::new(&settings).unwrap().send(&r).await.unwrap();
        assert_eq!(stay.status, 307);
    }

    #[tokio::test]
    async fn connection_errors_are_reported() {
        let client = Client::new(&Settings::default()).unwrap();
        let r = req(
            Method::Get,
            "http://127.0.0.1:1/".into(),
            ResolvedBody::None,
        );
        assert!(matches!(client.send(&r).await, Err(HttpError::Connect(_))));
        let empty = req(Method::Get, String::new(), ResolvedBody::None);
        assert!(matches!(
            client.send(&empty).await,
            Err(HttpError::InvalidUrl(_))
        ));
    }

    #[test]
    fn human_formats() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1,5 KB");
        assert_eq!(human_duration(Duration::from_millis(42)), "42 ms");
        assert_eq!(human_duration(Duration::from_millis(1240)), "1,24 s");
    }
}

//! Execução de requests HTTP.
//!
//! Recebe uma [`ResolvedRequest`] (variáveis já aplicadas) e devolve a
//! [`Response`] completa, com tempo total e tamanho do corpo.

use std::time::{Duration, Instant};

use caffeine_core::{ResolvedBody, ResolvedPart, ResolvedRequest};
use thiserror::Error;
use tokio::sync::mpsc::UnboundedSender;

mod sse;
pub mod ws;

pub use sse::{SseEvent, SseParser, is_event_stream, parse_sse};

/// Avisos durante o envio, para mostrar a resposta enquanto ela chega.
#[derive(Debug, Clone)]
pub enum Progress {
    /// Status e headers chegaram; o corpo ainda está vindo.
    Head {
        status: u16,
        reason: String,
        http_version: String,
        headers: Vec<(String, String)>,
    },
    /// Um evento SSE completo.
    Event(SseEvent),
}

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
    /// Resposta `text/event-stream`?
    pub fn is_sse(&self) -> bool {
        is_event_stream(self.content_type())
    }

    /// Eventos SSE do corpo (vazio se não for `text/event-stream`).
    pub fn events(&self) -> Vec<SseEvent> {
        if self.is_sse() {
            parse_sse(&self.body_text())
        } else {
            vec![]
        }
    }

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
    timeout: Option<Duration>,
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
        // O limite de tempo vale até os headers e para corpos comuns; um
        // stream SSE pode ficar aberto o quanto quiser.
        b = b.connect_timeout(Duration::from_secs(15));
        Ok(Self {
            inner: b.build()?,
            timeout: settings.timeout,
        })
    }

    pub async fn send(&self, req: &ResolvedRequest) -> Result<Response, HttpError> {
        self.send_with_progress(req, None).await
    }

    /// Como [`Client::send`], avisando por `progress` quando os headers chegam
    /// e a cada evento SSE.
    pub async fn send_with_progress(
        &self,
        req: &ResolvedRequest,
        progress: Option<UnboundedSender<Progress>>,
    ) -> Result<Response, HttpError> {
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
        let limit = self.timeout.unwrap_or(Duration::from_secs(60 * 60 * 24));
        let mut res = tokio::time::timeout(limit, rb.send())
            .await
            .map_err(|_| HttpError::Timeout)??;
        let status = res.status();
        let http_version = format!("{:?}", res.version());
        let url = res.url().to_string();
        let headers: Vec<(String, String)> = res
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let reason = status.canonical_reason().unwrap_or("").to_string();
        if let Some(tx) = &progress {
            let _ = tx.send(Progress::Head {
                status: status.as_u16(),
                reason: reason.clone(),
                http_version: http_version.clone(),
                headers: headers.clone(),
            });
        }
        let ct = headers
            .iter()
            .find(|(k, _): &&(String, String)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.as_str());
        let mut body = Vec::new();
        if is_event_stream(ct) {
            // Stream: sem limite de tempo; cada evento sai assim que fecha.
            let mut parser = SseParser::default();
            while let Some(chunk) = res.chunk().await? {
                body.extend_from_slice(&chunk);
                let evs = parser.push(&String::from_utf8_lossy(&chunk), start.elapsed());
                if let Some(tx) = &progress {
                    for ev in evs {
                        let _ = tx.send(Progress::Event(ev));
                    }
                }
            }
            if let (Some(ev), Some(tx)) = (parser.finish(start.elapsed()), &progress) {
                let _ = tx.send(Progress::Event(ev));
            }
        } else {
            let left = limit.saturating_sub(start.elapsed());
            body = tokio::time::timeout(left, res.bytes())
                .await
                .map_err(|_| HttpError::Timeout)??
                .to_vec();
        }
        let elapsed = start.elapsed();

        Ok(Response {
            status: status.as_u16(),
            reason,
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

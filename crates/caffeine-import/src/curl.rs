//! Comando cURL → request. Entende o que as ferramentas costumam gerar
//! ("Copy as cURL" do navegador, documentação de APIs), inclusive linhas
//! quebradas com `\` (bash) ou `^` (cmd do Windows).

use caffeine_core::{Auth, Body, MultipartField, MultipartValue, Request};

use crate::ImportError;
use crate::util::{self, kv};

pub fn looks_like_curl(s: &str) -> bool {
    let s = s.trim_start();
    let s = s.strip_prefix("$ ").unwrap_or(s);
    s.len() >= 4 && s[..4].eq_ignore_ascii_case("curl") && s[4..].starts_with(char::is_whitespace)
}

/// Quebra a linha como um shell faria: aspas simples e duplas, `$'...'`,
/// barra invertida e continuação de linha.
fn tokenize(input: &str) -> Result<Vec<String>, ImportError> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('\n') => {}
                // Campos de uma linha só apagam as quebras: "\  -H" era uma continuação.
                Some(' ' | '\t') => {
                    if in_token {
                        tokens.push(std::mem::take(&mut cur));
                        in_token = false;
                    }
                }
                Some('\r') => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                Some(n) => {
                    cur.push(n);
                    in_token = true;
                }
                None => {}
            },
            // Continuação de linha do cmd do Windows.
            '^' if matches!(chars.peek(), Some('\n' | '\r' | ' ')) => {
                while matches!(chars.peek(), Some('\n' | '\r' | ' ')) {
                    chars.next();
                }
            }
            '\'' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => return Err(ImportError::Curl("aspas simples sem fechar".into())),
                    }
                }
            }
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                in_token = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some('\\') => match chars.next() {
                            Some('n') => cur.push('\n'),
                            Some('t') => cur.push('\t'),
                            Some('r') => cur.push('\r'),
                            Some(o) => cur.push(o),
                            None => break,
                        },
                        Some(ch) => cur.push(ch),
                        None => return Err(ImportError::Curl("aspas sem fechar".into())),
                    }
                }
            }
            '"' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(e @ ('"' | '\\' | '$' | '`')) => cur.push(e),
                            Some('\n') => {}
                            Some(o) => {
                                cur.push('\\');
                                cur.push(o);
                            }
                            None => break,
                        },
                        Some(ch) => cur.push(ch),
                        None => return Err(ImportError::Curl("aspas duplas sem fechar".into())),
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            c => {
                cur.push(c);
                in_token = true;
            }
        }
    }
    if in_token {
        tokens.push(cur);
    }
    Ok(tokens)
}

/// Opções que levam valor e que podemos ignorar.
const IGNORED_WITH_VALUE: &[&str] = &[
    "-o",
    "--output",
    "-w",
    "--write-out",
    "-m",
    "--max-time",
    "--connect-timeout",
    "-x",
    "--proxy",
    "--retry",
    "-c",
    "--cookie-jar",
    "--cacert",
    "--cert",
    "--key",
    "-E",
    "--resolve",
    "--limit-rate",
    "-r",
    "--range",
    "--max-redirs",
    "-T",
    "--upload-file",
];

pub fn parse_curl(input: &str) -> Result<Request, ImportError> {
    let input = input.trim().strip_prefix("$ ").unwrap_or(input.trim());
    let tokens = tokenize(input)?;
    let mut it = tokens.into_iter().peekable();
    match it.next() {
        Some(t) if t.eq_ignore_ascii_case("curl") => {}
        _ => return Err(ImportError::Curl("não começa com curl".into())),
    }

    let mut method: Option<String> = None;
    let mut url: Option<String> = None;
    let mut headers = Vec::new();
    let mut data: Vec<String> = Vec::new();
    let mut data_is_json = false;
    let mut form = Vec::new();
    let mut user: Option<String> = None;
    let mut get = false;
    let mut head = false;

    while let Some(tok) = it.next() {
        // --opcao=valor
        let (flag, inline) = match tok.split_once('=') {
            Some((f, v)) if tok.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (tok.clone(), None),
        };
        // -XPOST, -HAccept:x
        let (flag, inline) = if inline.is_none()
            && flag.len() > 2
            && flag.starts_with('-')
            && !flag.starts_with("--")
            && matches!(
                &flag[..2],
                "-X" | "-H" | "-d" | "-u" | "-F" | "-A" | "-b" | "-e"
            ) {
            (flag[..2].to_string(), Some(flag[2..].to_string()))
        } else {
            (flag, inline)
        };
        let mut value = |name: &str| -> Result<String, ImportError> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => it
                    .next()
                    .ok_or_else(|| ImportError::Curl(format!("{name} sem valor"))),
            }
        };
        match flag.as_str() {
            "-X" | "--request" => method = Some(value(&flag)?.to_ascii_uppercase()),
            "-H" | "--header" => {
                let h = value(&flag)?;
                if let Some((k, v)) = h.split_once(':') {
                    let (k, v) = (k.trim(), v.trim());
                    if !k.is_empty() {
                        headers.push(kv(k, v, true));
                    }
                }
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-ascii" => {
                let v = value(&flag)?;
                if v.starts_with('@') && flag != "--data-raw" {
                    data.push(format!("<arquivo {}>", &v[1..]));
                } else {
                    data.push(v);
                }
            }
            "--data-urlencode" => {
                let v = value(&flag)?;
                // nome=valor: só o valor é codificado.
                let encoded = match v.split_once('=') {
                    Some((name, val)) => format!("{name}={}", encode(val)),
                    None => encode(&v),
                };
                data.push(encoded);
            }
            "--json" => {
                data.push(value(&flag)?);
                data_is_json = true;
            }
            "-F" | "--form" | "--form-string" => {
                let v = value(&flag)?;
                let (name, val) = v.split_once('=').unwrap_or((&v, ""));
                let field = match val.strip_prefix('@') {
                    Some(path) if flag != "--form-string" => MultipartField {
                        name: name.to_string(),
                        value: MultipartValue::File {
                            path: path.split(';').next().unwrap_or(path).to_string(),
                        },
                    },
                    _ => MultipartField {
                        name: name.to_string(),
                        value: MultipartValue::Text {
                            value: val.to_string(),
                        },
                    },
                };
                form.push(field);
            }
            "-u" | "--user" => user = Some(value(&flag)?),
            "-A" | "--user-agent" => headers.push(kv("User-Agent", &value(&flag)?, true)),
            "-b" | "--cookie" => headers.push(kv("Cookie", &value(&flag)?, true)),
            "-e" | "--referer" => headers.push(kv("Referer", &value(&flag)?, true)),
            "--url" => url = Some(value(&flag)?),
            "-G" | "--get" => get = true,
            "-I" | "--head" => head = true,
            f if IGNORED_WITH_VALUE.contains(&f) => {
                let _ = value(f)?;
            }
            f if f.starts_with('-') && f.len() > 1 => {} // -s, -L, -k, --compressed…
            _ => {
                if url.is_none() {
                    url = Some(tok);
                }
            }
        }
    }

    let url = url.ok_or_else(|| ImportError::Curl("faltou a URL".into()))?;
    let (base, mut query) = util::split_query(&url);
    let mut req = util::request(None, util::Orders::new().next(), "");
    req.name = name_from_url(&base);
    req.headers = headers;

    let content_type = req
        .headers
        .iter()
        .find(|h| h.key.eq_ignore_ascii_case("content-type"))
        .map(|h| h.value.clone())
        .unwrap_or_default();

    if !data.is_empty() && get {
        for d in &data {
            query.extend(util::parse_pairs(d));
        }
    } else if !data.is_empty() {
        let joined = data.join("&");
        let ct = content_type.to_ascii_lowercase();
        req.body = if data_is_json
            || ct.contains("json")
            || (ct.is_empty() && util::looks_like_json(&joined))
        {
            Body::Json {
                text: pretty_json(&joined),
            }
        } else if ct.is_empty() || ct.contains("x-www-form-urlencoded") {
            Body::Form {
                fields: util::parse_pairs(&joined),
            }
        } else {
            Body::Raw {
                text: joined,
                content_type: content_type.clone(),
            }
        };
        if data_is_json && content_type.is_empty() {
            req.headers
                .push(kv("Content-Type", "application/json", true));
        }
    } else if !form.is_empty() {
        req.body = Body::Multipart { fields: form };
    }
    // O Caffeine define Content-Type sozinho para formulários.
    if matches!(req.body, Body::Form { .. } | Body::Multipart { .. }) {
        req.headers
            .retain(|h| !h.key.eq_ignore_ascii_case("content-type"));
    }

    req.method = util::method(&match (&method, head, get) {
        (Some(m), _, _) => m.clone(),
        (None, true, _) => "HEAD".into(),
        (None, _, true) => "GET".into(),
        (None, _, _) if !matches!(req.body, Body::None) => "POST".into(),
        _ => "GET".into(),
    });
    req.url = base;
    req.query = query;

    if let Some(u) = user {
        let (username, password) = u.split_once(':').unwrap_or((&u, ""));
        req.auth = Auth::Basic {
            username: username.to_string(),
            password: password.to_string(),
        };
    }
    Ok(req)
}

fn pretty_json(s: &str) -> String {
    serde_json::from_str::<serde_json::Value>(s)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| s.to_string())
}

fn encode(s: &str) -> String {
    let mut out = String::new();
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

/// "https://api.x.com/v1/clientes/42" → "clientes/42".
fn name_from_url(url: &str) -> String {
    let no_scheme = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let path = no_scheme.split_once('/').map(|(_, p)| p).unwrap_or("");
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    match parts.len() {
        0 => no_scheme.split('/').next().unwrap_or(url).to_string(),
        1 => parts[0].to_string(),
        n => format!("{}/{}", parts[n - 2], parts[n - 1]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caffeine_core::Method;

    #[test]
    fn simple_get() {
        let r = parse_curl("curl https://api.x.com/v1/users?page=2&q=caf%C3%A9").unwrap();
        assert_eq!(r.method, Method::Get);
        assert_eq!(r.url, "https://api.x.com/v1/users");
        assert_eq!(r.query, vec![kv("page", "2", true), kv("q", "café", true)]);
        assert_eq!(r.name, "v1/users");
    }

    #[test]
    fn browser_copy_as_curl() {
        let cmd = r#"curl 'https://api.x.com/orders' \
  -H 'accept: application/json' \
  -H 'content-type: application/json' \
  --data-raw '{"item":"café","qty":2}' \
  --compressed"#;
        let r = parse_curl(cmd).unwrap();
        assert_eq!(r.method, Method::Post);
        assert_eq!(r.headers.len(), 2);
        match r.body {
            Body::Json { text } => assert!(text.contains("\"qty\": 2")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn method_flags_and_basic_auth() {
        let r = parse_curl("curl -XDELETE -u ana:s3nha \"https://x/a b\"").unwrap();
        assert_eq!(r.method, Method::Delete);
        assert_eq!(r.url, "https://x/a b");
        assert_eq!(
            r.auth,
            Auth::Basic {
                username: "ana".into(),
                password: "s3nha".into()
            }
        );
        assert_eq!(
            parse_curl("curl -I https://x").unwrap().method,
            Method::Head
        );
    }

    #[test]
    fn form_data_and_get() {
        let r = parse_curl("curl https://x/login -d user=ana -d 'pass=a%26b'").unwrap();
        assert_eq!(r.method, Method::Post);
        assert_eq!(
            r.body,
            Body::Form {
                fields: vec![kv("user", "ana", true), kv("pass", "a&b", true)]
            }
        );
        let r = parse_curl("curl -G https://x/s --data-urlencode 'q=a b'").unwrap();
        assert_eq!(r.method, Method::Get);
        assert_eq!(r.query, vec![kv("q", "a b", true)]);
        assert_eq!(r.body, Body::None);
    }

    #[test]
    fn multipart_and_json_flag() {
        let r =
            parse_curl("curl -F nome=Ana -F foto=@/tmp/a.png;type=image/png https://x/up").unwrap();
        assert_eq!(
            r.body,
            Body::Multipart {
                fields: vec![
                    MultipartField {
                        name: "nome".into(),
                        value: MultipartValue::Text {
                            value: "Ana".into()
                        }
                    },
                    MultipartField {
                        name: "foto".into(),
                        value: MultipartValue::File {
                            path: "/tmp/a.png".into()
                        }
                    },
                ]
            }
        );
        let r = parse_curl("curl --json '{\"a\":1}' https://x").unwrap();
        assert!(matches!(r.body, Body::Json { .. }));
        assert!(r.headers.iter().any(|h| h.key == "Content-Type"));
    }

    #[test]
    fn windows_cmd_continuation_and_raw_body() {
        let cmd = "curl \"https://x/xml\" ^\n -H \"Content-Type: text/xml\" ^\n --data \"<a/>\"";
        let r = parse_curl(cmd).unwrap();
        assert_eq!(
            r.body,
            Body::Raw {
                text: "<a/>".into(),
                content_type: "text/xml".into()
            }
        );
    }

    #[test]
    fn pasted_into_a_single_line_field() {
        // Campo de uma linha: as quebras somem, sobram "\" e espaços.
        let r = parse_curl("curl \\  'https://x/a' \\  -H 'Accept: */*' \\  -X PUT").unwrap();
        assert_eq!(r.url, "https://x/a");
        assert_eq!(r.method, caffeine_core::Method::Put);
        assert_eq!(r.headers.len(), 1);
    }

    #[test]
    fn errors() {
        assert!(parse_curl("curl -H 'x: y'").is_err());
        assert!(parse_curl("curl 'https://x").is_err());
        assert!(looks_like_curl("$ curl https://x"));
        assert!(!looks_like_curl("curling"));
    }
}

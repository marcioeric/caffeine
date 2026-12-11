//! Peças comuns aos importadores.

use caffeine_core::{Auth, Body, Folder, Id, KeyValue, Method, Request, Variable};
use serde_json::Value;

/// Gera chaves de ordem crescentes, na ordem em que os itens aparecem no arquivo.
pub struct Orders(ulid::Generator);

impl Orders {
    pub fn new() -> Self {
        Self(ulid::Generator::new())
    }

    pub fn next(&mut self) -> String {
        self.0
            .generate()
            .map(|u| u.to_string())
            .unwrap_or_else(|_| Id::new().to_string())
    }
}

pub fn method(s: &str) -> Method {
    let up = s.trim().to_ascii_uppercase();
    Method::ALL
        .into_iter()
        .find(|m| m.as_str() == up)
        .unwrap_or(Method::Get)
}

pub fn kv(key: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: value.to_string(),
        enabled,
    }
}

pub fn var(key: &str, value: &str, enabled: bool) -> Variable {
    Variable {
        key: key.to_string(),
        value: value.to_string(),
        secret: false,
        enabled,
    }
}

pub fn request(parent: Option<Id>, order: String, name: &str) -> Request {
    Request {
        protocol: Default::default(),
        grpc: None,
        id: Id::new(),
        parent,
        order,
        name: if name.trim().is_empty() {
            "Request sem nome".into()
        } else {
            name.to_string()
        },
        method: Method::Get,
        url: String::new(),
        path_params: vec![],
        query: vec![],
        headers: vec![],
        body: Body::None,
        auth: Auth::Inherit,
    }
}

pub fn folder(parent: Option<Id>, order: String, name: &str) -> Folder {
    Folder {
        id: Id::new(),
        parent,
        order,
        name: if name.trim().is_empty() {
            "Pasta sem nome".into()
        } else {
            name.to_string()
        },
        headers: vec![],
        auth: Auth::Inherit,
        variables: vec![],
    }
}

/// Texto de um campo JSON (string, número ou booleano).
pub fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

pub fn str_at<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Achata um objeto de variáveis do Insomnia (`{a: {b: 1}}` vira `a.b = 1`).
pub fn flatten_vars(prefix: &str, v: &Value, out: &mut Vec<Variable>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_vars(&key, child, out);
            }
        }
        other if !prefix.is_empty() => out.push(var(prefix, &text(other), true)),
        _ => {}
    }
}

/// `{{ _.nome }}` (Insomnia) vira `{{ nome }}`. Tags de template (`{% ... %}`)
/// ficam como estão e geram aviso em quem chama.
pub fn convert_vars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = after[..end].trim();
        let name = name.strip_prefix("_.").unwrap_or(name);
        out.push_str("{{ ");
        out.push_str(name);
        out.push_str(" }}");
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// Decodifica `%XX` e `+` (para corpo de formulário).
pub fn percent_decode(s: &str, plus_is_space: bool) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Separa `a=1&b=2` em pares decodificados.
pub fn parse_pairs(s: &str) -> Vec<KeyValue> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            kv(&percent_decode(k, true), &percent_decode(v, true), true)
        })
        .collect()
}

/// Tira a query string da URL e devolve (url sem query, pares).
pub fn split_query(url: &str) -> (String, Vec<KeyValue>) {
    let (base, frag) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };
    let Some((path, query)) = base.split_once('?') else {
        return (url.to_string(), vec![]);
    };
    let mut path = path.to_string();
    if let Some(f) = frag {
        path.push('#');
        path.push_str(f);
    }
    (path, parse_pairs(query))
}

/// Corpo a partir do tipo de conteúdo e do texto.
pub fn body_from_text(content_type: &str, text: String) -> Body {
    let ct = content_type.to_ascii_lowercase();
    if text.is_empty() {
        return Body::None;
    }
    if ct.contains("json") || (ct.is_empty() && looks_like_json(&text)) {
        Body::Json { text }
    } else {
        Body::Raw {
            text,
            content_type: if content_type.is_empty() {
                "text/plain".into()
            } else {
                content_type.to_string()
            },
        }
    }
}

pub fn looks_like_json(s: &str) -> bool {
    let t = s.trim_start();
    (t.starts_with('{') || t.starts_with('[')) && serde_json::from_str::<Value>(s).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_insomnia_variables() {
        assert_eq!(
            convert_vars("{{ _.base_url }}/a/{{id}}"),
            "{{ base_url }}/a/{{ id }}"
        );
        assert_eq!(convert_vars("sem fim {{ x"), "sem fim {{ x");
    }

    #[test]
    fn decodes_percent_and_pairs() {
        assert_eq!(percent_decode("a%20b+c%zz", true), "a b c%zz");
        assert_eq!(percent_decode("100%", false), "100%");
        assert_eq!(
            parse_pairs("q=caf%C3%A9&x"),
            vec![kv("q", "café", true), kv("x", "", true)]
        );
        let (u, q) = split_query("https://a/b?x=1&y=2#top");
        assert_eq!(u, "https://a/b#top");
        assert_eq!(q.len(), 2);
    }

    #[test]
    fn flattens_nested_variables() {
        let v: Value = serde_json::json!({"api": {"url": "x", "v": 2}, "on": true});
        let mut out = vec![];
        flatten_vars("", &v, &mut out);
        let mut keys: Vec<_> = out
            .iter()
            .map(|v| (v.key.as_str(), v.value.as_str()))
            .collect();
        keys.sort();
        assert_eq!(keys, vec![("api.url", "x"), ("api.v", "2"), ("on", "true")]);
    }
}

//! Coleções do Postman (formato v2.0 e v2.1).

use caffeine_core::{ApiKeyLocation, Auth, Body, Id, KeyValue, MultipartField, MultipartValue};
use serde_json::Value;

use crate::util::{self, Orders, arr, convert_vars, kv, str_at, text};
use crate::{ImportError, Imported, Source};

pub fn matches(v: &Value) -> bool {
    let schema = v
        .pointer("/info/schema")
        .and_then(Value::as_str)
        .unwrap_or("");
    schema.contains("getpostman.com") || (v.get("info").is_some() && v.get("item").is_some())
}

struct Ctx {
    orders: Orders,
    out: Imported,
}

impl Ctx {
    fn warn(&mut self, w: String) {
        if !self.out.warnings.contains(&w) {
            self.out.warnings.push(w);
        }
    }

    /// Texto vindo do Postman: variáveis no formato do Caffeine e aviso para as dinâmicas.
    fn t(&mut self, s: &str) -> String {
        if s.contains("{{$") {
            self.warn(
                "Variáveis dinâmicas do Postman ({{$guid}}, {{$timestamp}}…) ainda não existem no Caffeine e ficaram como texto.".into(),
            );
        }
        convert_vars(s)
    }
}

pub fn import(v: &Value) -> Result<Imported, ImportError> {
    let items = v
        .get("item")
        .and_then(Value::as_array)
        .ok_or_else(|| ImportError::Invalid("coleção do Postman sem \"item\"".into()))?;
    let mut ctx = Ctx {
        orders: Orders::new(),
        out: Imported {
            source: Source::Postman,
            name: v
                .pointer("/info/name")
                .and_then(Value::as_str)
                .map(str::to_string),
            folders: vec![],
            requests: vec![],
            variables: vec![],
            environments: vec![],
            warnings: vec![],
        },
    };
    for var in arr(v, "variable") {
        let key = str_at(var, "key");
        if !key.is_empty() {
            let value = text(var.get("value").unwrap_or(&Value::Null));
            let value = ctx.t(&value);
            let enabled = !var
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            ctx.out.variables.push(util::var(key, &value, enabled));
        }
    }
    // Auth da coleção vale para tudo: vira auth da pasta raiz criada por quem importa.
    if let Some(a) = v.get("auth") {
        let auth = auth(&mut ctx, a);
        if !matches!(auth, Auth::Inherit) {
            ctx.warn(
                "A autenticação da coleção foi aplicada às pastas e requests de primeiro nível."
                    .into(),
            );
            walk(&mut ctx, None, items, Some(&auth));
            return Ok(ctx.out);
        }
    }
    walk(&mut ctx, None, items, None);
    Ok(ctx.out)
}

fn walk(ctx: &mut Ctx, parent: Option<Id>, items: &[Value], top_auth: Option<&Auth>) {
    for item in items {
        let name = str_at(item, "name");
        if let Some(children) = item.get("item").and_then(Value::as_array) {
            let mut f = util::folder(parent, ctx.orders.next(), name);
            f.auth = item
                .get("auth")
                .map(|a| auth(ctx, a))
                .unwrap_or(Auth::Inherit);
            if matches!(f.auth, Auth::Inherit)
                && let Some(a) = top_auth
            {
                f.auth = a.clone();
            }
            for var in arr(item, "variable") {
                let key = str_at(var, "key");
                if !key.is_empty() {
                    let value = text(var.get("value").unwrap_or(&Value::Null));
                    let value = ctx.t(&value);
                    f.variables.push(util::var(key, &value, true));
                }
            }
            let id = f.id;
            ctx.out.folders.push(f);
            walk(ctx, Some(id), children, None);
        } else if let Some(req) = item.get("request") {
            let mut r = request(ctx, parent, name, req);
            if matches!(r.auth, Auth::Inherit)
                && let Some(a) = top_auth
            {
                r.auth = a.clone();
            }
            ctx.out.requests.push(r);
        }
    }
}

fn request(ctx: &mut Ctx, parent: Option<Id>, name: &str, req: &Value) -> caffeine_core::Request {
    let mut r = util::request(parent, ctx.orders.next(), name);
    // Forma curta: "request": "https://…"
    if let Some(url) = req.as_str() {
        let (u, q) = util::split_query(&ctx.t(url));
        r.url = u;
        r.query = q;
        return r;
    }
    r.method = util::method(str_at(req, "method"));
    r.headers = pairs(ctx, arr(req, "header"), "key");

    match req.get("url") {
        Some(Value::String(s)) => {
            let (u, q) = util::split_query(&ctx.t(s));
            r.url = u;
            r.query = q;
        }
        Some(u @ Value::Object(_)) => {
            let raw = ctx.t(str_at(u, "raw"));
            let (base, from_raw) = util::split_query(&raw);
            r.url = base;
            r.query = if u.get("query").is_some() {
                pairs(ctx, arr(u, "query"), "key")
            } else {
                from_raw
            };
            r.path_params = arr(u, "variable")
                .iter()
                .filter(|p| !str_at(p, "key").is_empty())
                .map(|p| {
                    let value = text(p.get("value").unwrap_or(&Value::Null));
                    kv(str_at(p, "key"), &ctx.t(&value), true)
                })
                .collect();
        }
        _ => {}
    }

    if let Some(b) = req.get("body") {
        r.body = body(ctx, b, &r.headers);
    }
    r.auth = req
        .get("auth")
        .map(|a| auth(ctx, a))
        .unwrap_or(Auth::Inherit);
    r
}

fn pairs(ctx: &mut Ctx, list: &[Value], key_field: &str) -> Vec<KeyValue> {
    list.iter()
        .filter(|p| !str_at(p, key_field).is_empty())
        .map(|p| {
            let value = text(p.get("value").unwrap_or(&Value::Null));
            let enabled = !p.get("disabled").and_then(Value::as_bool).unwrap_or(false);
            kv(&ctx.t(str_at(p, key_field)), &ctx.t(&value), enabled)
        })
        .collect()
}

fn body(ctx: &mut Ctx, b: &Value, headers: &[KeyValue]) -> Body {
    match str_at(b, "mode") {
        "raw" => {
            let raw = ctx.t(str_at(b, "raw"));
            let lang = b
                .pointer("/options/raw/language")
                .and_then(Value::as_str)
                .unwrap_or("");
            let ct = headers
                .iter()
                .find(|h| h.key.eq_ignore_ascii_case("content-type"))
                .map(|h| h.value.as_str())
                .unwrap_or(match lang {
                    "json" => "application/json",
                    "xml" => "application/xml",
                    "html" => "text/html",
                    "javascript" => "application/javascript",
                    _ => "",
                });
            util::body_from_text(ct, raw)
        }
        "urlencoded" => Body::Form {
            fields: pairs(ctx, arr(b, "urlencoded"), "key"),
        },
        "formdata" => Body::Multipart {
            fields: arr(b, "formdata")
                .iter()
                .filter(|p| !str_at(p, "key").is_empty())
                .filter(|p| !p.get("disabled").and_then(Value::as_bool).unwrap_or(false))
                .map(|p| MultipartField {
                    name: str_at(p, "key").to_string(),
                    value: if str_at(p, "type") == "file" {
                        MultipartValue::File {
                            path: match p.get("src") {
                                Some(Value::Array(a)) => a.first().map(text).unwrap_or_default(),
                                Some(s) => text(s),
                                None => String::new(),
                            },
                        }
                    } else {
                        MultipartValue::Text {
                            value: convert_vars(&text(p.get("value").unwrap_or(&Value::Null))),
                        }
                    },
                })
                .collect(),
        },
        "file" => Body::File {
            path: b.pointer("/file/src").map(text).unwrap_or_default(),
        },
        "graphql" => {
            ctx.warn("Bodies GraphQL viraram JSON com query e variables.".into());
            let query = b.pointer("/graphql/query").map(text).unwrap_or_default();
            let vars = b
                .pointer("/graphql/variables")
                .map(text)
                .unwrap_or_default();
            let vars: Value = serde_json::from_str(&vars).unwrap_or(Value::Null);
            let json = serde_json::json!({ "query": query, "variables": vars });
            Body::Json {
                text: serde_json::to_string_pretty(&json).unwrap_or_default(),
            }
        }
        _ => Body::None,
    }
}

/// Parâmetro de auth: v2.1 usa lista `[{key, value}]`, v2.0 usa objeto.
fn param(a: &Value, kind: &str, key: &str) -> String {
    match a.get(kind) {
        Some(Value::Array(list)) => list
            .iter()
            .find(|p| str_at(p, "key") == key)
            .and_then(|p| p.get("value"))
            .map(text)
            .unwrap_or_default(),
        Some(obj @ Value::Object(_)) => obj.get(key).map(text).unwrap_or_default(),
        _ => String::new(),
    }
}

fn auth(ctx: &mut Ctx, a: &Value) -> Auth {
    match str_at(a, "type") {
        "noauth" => Auth::None,
        "bearer" => Auth::Bearer {
            token: ctx.t(&param(a, "bearer", "token")),
        },
        "basic" => Auth::Basic {
            username: ctx.t(&param(a, "basic", "username")),
            password: ctx.t(&param(a, "basic", "password")),
        },
        "apikey" => Auth::ApiKey {
            key: ctx.t(&param(a, "apikey", "key")),
            value: ctx.t(&param(a, "apikey", "value")),
            location: if param(a, "apikey", "in") == "query" {
                ApiKeyLocation::Query
            } else {
                ApiKeyLocation::Header
            },
        },
        "" | "inherit" => Auth::Inherit,
        other => {
            ctx.warn(format!(
                "Autenticação \"{other}\" do Postman ainda não é suportada; as requests ficaram herdando da pasta."
            ));
            Auth::Inherit
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caffeine_core::Method;

    const COLLECTION: &str = r#"{
      "info": {"name": "Loja", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
      "variable": [{"key": "base", "value": "https://api.loja.com"}],
      "item": [
        {"name": "Clientes", "auth": {"type": "bearer", "bearer": [{"key": "token", "value": "{{tk}}"}]},
         "item": [
           {"name": "Buscar cliente", "request": {
              "method": "GET",
              "header": [{"key": "Accept", "value": "application/json"}, {"key": "X-Off", "value": "1", "disabled": true}],
              "url": {"raw": "{{base}}/clientes/:id?expand=true", "query": [{"key": "expand", "value": "true"}],
                      "variable": [{"key": "id", "value": "42"}]}
           }},
           {"name": "Criar cliente", "request": {
              "method": "POST",
              "body": {"mode": "raw", "raw": "{\"nome\": \"Ana\", \"id\": \"{{$guid}}\"}", "options": {"raw": {"language": "json"}}},
              "url": "{{base}}/clientes"
           }}
         ]},
        {"name": "Login", "request": {
           "method": "POST",
           "auth": {"type": "basic", "basic": [{"key": "username", "value": "ana"}, {"key": "password", "value": "x"}]},
           "body": {"mode": "urlencoded", "urlencoded": [{"key": "a", "value": "1"}]},
           "url": "{{base}}/login"
        }},
        {"name": "Atalho", "request": "https://x.com/a?b=1"}
      ]
    }"#;

    #[test]
    fn imports_a_collection() {
        let got = crate::import(COLLECTION).unwrap();
        assert_eq!(got.source, Source::Postman);
        assert_eq!(got.name.as_deref(), Some("Loja"));
        assert_eq!(got.variables[0].key, "base");
        assert_eq!(got.folders.len(), 1);
        let folder = &got.folders[0];
        assert_eq!(
            folder.auth,
            Auth::Bearer {
                token: "{{ tk }}".into()
            }
        );

        let names: Vec<_> = got.requests.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Buscar cliente", "Criar cliente", "Login", "Atalho"]
        );
        let get = &got.requests[0];
        assert_eq!(get.parent, Some(folder.id));
        assert_eq!(get.url, "{{ base }}/clientes/:id");
        assert_eq!(get.path_params, vec![kv("id", "42", true)]);
        assert_eq!(get.query, vec![kv("expand", "true", true)]);
        assert!(!get.headers[1].enabled);

        let post = &got.requests[1];
        assert_eq!(post.method, Method::Post);
        assert!(matches!(post.body, Body::Json { .. }));
        assert!(got.warnings.iter().any(|w| w.contains("dinâmicas")));

        let login = &got.requests[2];
        assert_eq!(login.parent, None);
        assert!(matches!(login.auth, Auth::Basic { .. }));
        assert_eq!(
            login.body,
            Body::Form {
                fields: vec![kv("a", "1", true)]
            }
        );

        assert_eq!(got.requests[3].query, vec![kv("b", "1", true)]);
        // A ordem segue o arquivo.
        assert!(got.requests[0].order < got.requests[1].order);
    }
}

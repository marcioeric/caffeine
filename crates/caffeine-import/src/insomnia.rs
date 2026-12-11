//! Exports do Insomnia: v4 (JSON com lista de `resources`) e v5 (YAML em árvore).

use std::collections::HashMap;

use caffeine_core::{
    ApiKeyLocation, Auth, Body, Environment, Folder, Id, KeyValue, MultipartField, MultipartValue,
    Request,
};
use serde_json::Value;

use crate::util::{self, Orders, arr, convert_vars, flatten_vars, kv, str_at, text};
use crate::{ImportError, Imported, Source};

pub fn matches_v4(v: &Value) -> bool {
    v.get("_type").and_then(Value::as_str) == Some("export") && v.get("resources").is_some()
}

pub fn matches_v5(v: &Value) -> bool {
    str_at(v, "type").starts_with("collection.insomnia.rest/")
}

struct Ctx {
    orders: Orders,
    out: Imported,
}

impl Ctx {
    fn new(source: Source, name: Option<String>) -> Self {
        Self {
            orders: Orders::new(),
            out: Imported {
                source,
                name,
                folders: vec![],
                requests: vec![],
                variables: vec![],
                environments: vec![],
                warnings: vec![],
            },
        }
    }

    fn warn(&mut self, w: String) {
        if !self.out.warnings.contains(&w) {
            self.out.warnings.push(w);
        }
    }

    fn t(&mut self, s: &str) -> String {
        if s.contains("{%") {
            self.warn(
                "Tags de template do Insomnia ({% response %}, {% uuid %}…) ainda não existem no Caffeine e ficaram como texto.".into(),
            );
        }
        convert_vars(s)
    }

    fn vars(&mut self, data: Option<&Value>) -> Vec<caffeine_core::Variable> {
        let mut out = Vec::new();
        if let Some(d) = data {
            flatten_vars("", d, &mut out);
        }
        for v in &mut out {
            v.value = self.t(&v.value);
        }
        out
    }

    fn pairs(&mut self, list: &[Value]) -> Vec<KeyValue> {
        list.iter()
            .filter(|p| !str_at(p, "name").is_empty())
            .map(|p| {
                let enabled = !p.get("disabled").and_then(Value::as_bool).unwrap_or(false);
                let value = text(p.get("value").unwrap_or(&Value::Null));
                kv(&self.t(str_at(p, "name")), &self.t(&value), enabled)
            })
            .collect()
    }

    fn auth(&mut self, a: Option<&Value>) -> Auth {
        let Some(a) = a.filter(|a| a.as_object().is_some_and(|o| !o.is_empty())) else {
            return Auth::Inherit;
        };
        if a.get("disabled").and_then(Value::as_bool).unwrap_or(false) {
            return Auth::None;
        }
        match str_at(a, "type") {
            "none" => Auth::None,
            "bearer" => {
                let prefix = str_at(a, "prefix");
                if !prefix.is_empty() && !prefix.eq_ignore_ascii_case("bearer") {
                    self.warn(format!(
                        "O prefixo \"{prefix}\" do token foi trocado por \"Bearer\"."
                    ));
                }
                Auth::Bearer {
                    token: self.t(str_at(a, "token")),
                }
            }
            "basic" => Auth::Basic {
                username: self.t(str_at(a, "username")),
                password: self.t(str_at(a, "password")),
            },
            "apikey" => Auth::ApiKey {
                key: self.t(str_at(a, "key")),
                value: self.t(str_at(a, "value")),
                location: if str_at(a, "addTo") == "queryParams" {
                    ApiKeyLocation::Query
                } else {
                    ApiKeyLocation::Header
                },
            },
            other => {
                self.warn(format!(
                    "Autenticação \"{other}\" do Insomnia ainda não é suportada; as requests ficaram herdando da pasta."
                ));
                Auth::Inherit
            }
        }
    }

    fn body(&mut self, b: Option<&Value>, headers: &mut Vec<KeyValue>) -> Body {
        let Some(b) = b else {
            return Body::None;
        };
        let mime = str_at(b, "mimeType").to_ascii_lowercase();
        let body = match mime.as_str() {
            "application/x-www-form-urlencoded" => Body::Form {
                fields: self.pairs(arr(b, "params")),
            },
            "multipart/form-data" => Body::Multipart {
                fields: arr(b, "params")
                    .iter()
                    .filter(|p| !str_at(p, "name").is_empty())
                    .filter(|p| !p.get("disabled").and_then(Value::as_bool).unwrap_or(false))
                    .map(|p| MultipartField {
                        name: str_at(p, "name").to_string(),
                        value: if str_at(p, "type") == "file" {
                            MultipartValue::File {
                                path: str_at(p, "fileName").to_string(),
                            }
                        } else {
                            MultipartValue::Text {
                                value: convert_vars(&text(p.get("value").unwrap_or(&Value::Null))),
                            }
                        },
                    })
                    .collect(),
            },
            "application/octet-stream" if !str_at(b, "fileName").is_empty() => Body::File {
                path: str_at(b, "fileName").to_string(),
            },
            "application/graphql" => {
                // O Insomnia guarda {"query": ..., "variables": {...}} como texto.
                let raw = self.t(str_at(b, "text"));
                let v: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                Body::Graphql {
                    query: v.get("query").map(text).unwrap_or(raw),
                    variables: match v.get("variables") {
                        Some(Value::Null) | None => String::new(),
                        Some(vars) => serde_json::to_string_pretty(vars).unwrap_or_default(),
                    },
                }
            }
            _ => {
                let text = self.t(str_at(b, "text"));
                util::body_from_text(&mime, text)
            }
        };
        // O Caffeine define Content-Type sozinho para formulários.
        if matches!(body, Body::Form { .. } | Body::Multipart { .. }) {
            headers.retain(|h| !h.key.eq_ignore_ascii_case("content-type"));
        }
        body
    }

    /// Request no formato comum às duas versões.
    fn request(&mut self, parent: Option<Id>, r: &Value) -> Request {
        let mut req = util::request(parent, self.orders.next(), str_at(r, "name"));
        req.method = util::method(str_at(r, "method"));
        let url = self.t(str_at(r, "url"));
        let (base, mut query) = util::split_query(&url);
        req.url = base;
        query.extend(self.pairs(arr(r, "parameters")));
        req.query = query;
        req.path_params = self.pairs(arr(r, "pathParameters"));
        let mut headers = self.pairs(arr(r, "headers"));
        req.body = self.body(r.get("body"), &mut headers);
        req.headers = headers;
        req.auth = self.auth(r.get("authentication"));
        req
    }

    fn folder(&mut self, parent: Option<Id>, g: &Value) -> Folder {
        let mut f = util::folder(parent, self.orders.next(), str_at(g, "name"));
        f.variables = self.vars(g.get("environment"));
        f.headers = self.pairs(arr(g, "headers"));
        f.auth = self.auth(g.get("authentication"));
        f
    }

    fn sub_environment(&mut self, e: &Value) -> Environment {
        Environment {
            id: Id::new(),
            name: match str_at(e, "name") {
                "" => "Ambiente importado".into(),
                n => n.to_string(),
            },
            is_base: false,
            color: e
                .get("color")
                .or_else(|| e.pointer("/meta/color"))
                .and_then(Value::as_str)
                .map(str::to_string),
            variables: self.vars(e.get("data")),
        }
    }
}

fn sort_key(v: &Value) -> f64 {
    v.get("metaSortKey")
        .or_else(|| v.pointer("/meta/sortKey"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

// ---------- v4 ----------

pub fn import_v4(v: &Value) -> Result<Imported, ImportError> {
    let resources = arr(v, "resources");
    let workspaces: Vec<&Value> = resources
        .iter()
        .filter(|r| str_at(r, "_type") == "workspace")
        .collect();
    let name = match workspaces.as_slice() {
        [w] => Some(str_at(w, "name").to_string()).filter(|n| !n.is_empty()),
        _ => None,
    };
    let mut ctx = Ctx::new(Source::InsomniaV4, name);

    let mut children: HashMap<&str, Vec<&Value>> = HashMap::new();
    for r in resources {
        children.entry(str_at(r, "parentId")).or_default().push(r);
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| sort_key(a).total_cmp(&sort_key(b)));
    }

    let roots: Vec<&str> = if workspaces.is_empty() {
        // Export sem workspace: itens cujo pai não está no arquivo.
        let ids: Vec<&str> = resources.iter().map(|r| str_at(r, "_id")).collect();
        let mut r: Vec<&str> = resources
            .iter()
            .map(|r| str_at(r, "parentId"))
            .filter(|p| !ids.contains(p))
            .collect();
        r.dedup();
        r
    } else {
        workspaces.iter().map(|w| str_at(w, "_id")).collect()
    };

    for root in &roots {
        walk_v4(&mut ctx, &children, root, None, 0);
        // Ambiente base do workspace e seus sub-ambientes.
        for base in children.get(root).into_iter().flatten() {
            if str_at(base, "_type") != "environment" {
                continue;
            }
            let vars = ctx.vars(base.get("data"));
            ctx.out.variables.extend(vars);
            for sub in children.get(str_at(base, "_id")).into_iter().flatten() {
                if str_at(sub, "_type") == "environment" {
                    let env = ctx.sub_environment(sub);
                    ctx.out.environments.push(env);
                }
            }
        }
    }
    if resources
        .iter()
        .any(|r| str_at(r, "_type") == "grpc_request")
    {
        ctx.warn("Requests gRPC não foram importadas.".into());
    }
    if resources
        .iter()
        .any(|r| str_at(r, "_type") == "websocket_request")
    {
        ctx.warn("Requests WebSocket não foram importadas.".into());
    }
    Ok(ctx.out)
}

fn walk_v4(
    ctx: &mut Ctx,
    children: &HashMap<&str, Vec<&Value>>,
    id: &str,
    parent: Option<Id>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    for item in children.get(id).into_iter().flatten() {
        match str_at(item, "_type") {
            "request_group" => {
                let f = ctx.folder(parent, item);
                let fid = f.id;
                ctx.out.folders.push(f);
                walk_v4(ctx, children, str_at(item, "_id"), Some(fid), depth + 1);
            }
            "request" => {
                let r = ctx.request(parent, item);
                ctx.out.requests.push(r);
            }
            _ => {}
        }
    }
}

// ---------- v5 ----------

pub fn import_v5(v: &Value) -> Result<Imported, ImportError> {
    let name = Some(str_at(v, "name").to_string()).filter(|n| !n.is_empty());
    let mut ctx = Ctx::new(Source::InsomniaV5, name);
    if !str_at(v, "type").starts_with("collection.") {
        return Err(ImportError::Invalid(
            "este arquivo do Insomnia não é uma coleção".into(),
        ));
    }
    walk_v5(&mut ctx, arr(v, "collection"), None, 0);
    if let Some(envs) = v.get("environments") {
        let vars = ctx.vars(envs.get("data"));
        ctx.out.variables.extend(vars);
        for sub in arr(envs, "subEnvironments") {
            let env = ctx.sub_environment(sub);
            ctx.out.environments.push(env);
        }
    }
    Ok(ctx.out)
}

fn walk_v5(ctx: &mut Ctx, items: &[Value], parent: Option<Id>, depth: usize) {
    if depth > 64 {
        return;
    }
    let mut items: Vec<&Value> = items.iter().collect();
    items.sort_by(|a, b| sort_key(a).total_cmp(&sort_key(b)));
    for item in items {
        if let Some(children) = item.get("children").and_then(Value::as_array) {
            let f = ctx.folder(parent, item);
            let fid = f.id;
            ctx.out.folders.push(f);
            walk_v5(ctx, children, Some(fid), depth + 1);
        } else if item.get("url").is_some() || item.get("method").is_some() {
            let r = ctx.request(parent, item);
            ctx.out.requests.push(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caffeine_core::Method;

    const V4: &str = r##"{
      "_type": "export", "__export_format": 4, "__export_source": "insomnia.desktop.app:v2023.5.8",
      "resources": [
        {"_id": "wrk_1", "_type": "workspace", "name": "Pedidos"},
        {"_id": "env_base", "_type": "environment", "parentId": "wrk_1", "name": "Base Environment",
         "data": {"base_url": "https://api.x.com", "auth": {"token": "abc"}}},
        {"_id": "env_dev", "_type": "environment", "parentId": "env_base", "name": "Dev", "color": "#7d69cb",
         "data": {"base_url": "http://localhost:3000"}},
        {"_id": "fld_1", "_type": "request_group", "parentId": "wrk_1", "name": "Pedidos", "metaSortKey": -10,
         "environment": {"versao": "v2"}},
        {"_id": "req_2", "_type": "request", "parentId": "fld_1", "name": "Criar", "method": "POST", "metaSortKey": 2,
         "url": "{{ _.base_url }}/{{ _.versao }}/pedidos",
         "body": {"mimeType": "application/json", "text": "{\"id\": \"{% uuid 'v4' %}\"}"},
         "headers": [{"name": "Content-Type", "value": "application/json"}],
         "authentication": {"type": "bearer", "token": "{{ _.auth.token }}"}},
        {"_id": "req_1", "_type": "request", "parentId": "fld_1", "name": "Listar", "method": "GET", "metaSortKey": 1,
         "url": "{{ _.base_url }}/pedidos?status=aberto",
         "parameters": [{"name": "page", "value": "1"}, {"name": "x", "value": "y", "disabled": true}],
         "authentication": {}},
        {"_id": "req_3", "_type": "request", "parentId": "wrk_1", "name": "Upload", "method": "POST", "metaSortKey": 5,
         "url": "https://x/up",
         "body": {"mimeType": "multipart/form-data", "params": [{"name": "f", "type": "file", "fileName": "/a.png"}, {"name": "n", "value": "1"}]},
         "headers": [{"name": "Content-Type", "value": "multipart/form-data"}]},
        {"_id": "ws_1", "_type": "websocket_request", "parentId": "wrk_1", "name": "WS"}
      ]
    }"##;

    #[test]
    fn imports_v4() {
        let got = crate::import(V4).unwrap();
        assert_eq!(got.source, Source::InsomniaV4);
        assert_eq!(got.name.as_deref(), Some("Pedidos"));
        // A ordem das chaves depende do serde_json (com ou sem preserve_order).
        let mut keys: Vec<_> = got.variables.iter().map(|v| v.key.as_str()).collect();
        keys.sort();
        assert_eq!(keys, vec!["auth.token", "base_url"]);
        assert_eq!(got.environments.len(), 1);
        assert_eq!(got.environments[0].name, "Dev");
        assert_eq!(got.environments[0].color.as_deref(), Some("#7d69cb"));

        assert_eq!(got.folders.len(), 1);
        assert_eq!(got.folders[0].variables[0].key, "versao");
        let names: Vec<_> = got.requests.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["Listar", "Criar", "Upload"]);

        let list = &got.requests[0];
        assert_eq!(list.url, "{{ base_url }}/pedidos");
        assert_eq!(list.query.len(), 3);
        assert!(!list.query[2].enabled);
        assert_eq!(list.auth, Auth::Inherit);

        let create = &got.requests[1];
        assert_eq!(create.method, Method::Post);
        assert_eq!(create.url, "{{ base_url }}/{{ versao }}/pedidos");
        assert_eq!(
            create.auth,
            Auth::Bearer {
                token: "{{ auth.token }}".into()
            }
        );
        assert!(matches!(create.body, Body::Json { .. }));

        let up = &got.requests[2];
        assert_eq!(up.parent, None);
        assert!(up.headers.is_empty());
        assert!(matches!(&up.body, Body::Multipart { fields } if fields.len() == 2));

        assert!(got.warnings.iter().any(|w| w.contains("Tags de template")));
        assert!(got.warnings.iter().any(|w| w.contains("WebSocket")));
    }

    const V5: &str = r#"
type: collection.insomnia.rest/5.0
name: Minha API
meta:
  id: wrk_abc
collection:
  - name: Usuários
    meta:
      id: fld_1
      sortKey: -1
    headers:
      - name: X-Time
        value: caffeine
    authentication:
      type: basic
      username: ana
      password: "{{ _.senha }}"
    children:
      - url: "{{ _.base_url }}/usuarios/:id"
        name: Buscar
        meta:
          id: req_1
          sortKey: 1
        method: GET
        pathParameters:
          - name: id
            value: "7"
  - url: https://x/health
    name: Saúde
    meta:
      id: req_2
      sortKey: 3
    method: GET
environments:
  name: Base Environment
  data:
    base_url: https://api.x.com
    senha: segredo
  subEnvironments:
    - name: Produção
      data:
        base_url: https://prod.x.com
"#;

    #[test]
    fn graphql_body() {
        let doc = r#"{"_type":"export","resources":[
          {"_id":"wrk","_type":"workspace","name":"G"},
          {"_id":"r","_type":"request","parentId":"wrk","name":"q","method":"POST","url":"https://x/graphql",
           "body":{"mimeType":"application/graphql","text":"{\"query\":\"{ me { id } }\",\"variables\":{\"a\":1}}"}}]}"#;
        let got = crate::import(doc).unwrap();
        match &got.requests[0].body {
            Body::Graphql { query, variables } => {
                assert_eq!(query, "{ me { id } }");
                assert!(variables.contains("\"a\": 1"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn imports_v5() {
        let got = crate::import(V5).unwrap();
        assert_eq!(got.source, Source::InsomniaV5);
        assert_eq!(got.name.as_deref(), Some("Minha API"));
        assert_eq!(got.variables.len(), 2);
        assert_eq!(got.environments[0].name, "Produção");
        let f = &got.folders[0];
        assert_eq!(f.name, "Usuários");
        assert_eq!(f.headers, vec![kv("X-Time", "caffeine", true)]);
        assert_eq!(
            f.auth,
            Auth::Basic {
                username: "ana".into(),
                password: "{{ senha }}".into()
            }
        );
        let r = &got.requests[0];
        assert_eq!(r.parent, Some(f.id));
        assert_eq!(r.url, "{{ base_url }}/usuarios/:id");
        assert_eq!(r.path_params, vec![kv("id", "7", true)]);
        assert_eq!(got.requests[1].parent, None);
        assert!(got.warnings.is_empty());
    }
}

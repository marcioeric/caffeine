//! Uma request aberta: barra de URL, abas da request e painel de resposta.

use caffeine_core::{Auth, Body, GrpcConfig, KeyValue, Method, Protocol, Request, Scope};
use caffeine_http::ws::{self, WsEvent, WsHandle};
use caffeine_http::{
    Client, HttpError, Progress, Response, Settings, SseEvent, human_duration, human_size,
};
use caffeine_store::HistorySummary;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};

use crate::auth_editor::{AuthChanged, AuthEditor};
use crate::body_editor::{BodyChanged, BodyEditor};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Disableable as _, IndexPath, Sizable, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::kv_editor::{KvChanged, KvEditor};
use crate::message_log::{Dir, LogEntry, render_log};
use crate::runtime;
use crate::theme;

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

fn method_from_str(s: &str) -> Method {
    Method::ALL
        .into_iter()
        .find(|m| m.as_str() == s)
        .unwrap_or(Method::Get)
}

enum ResponseState {
    Empty,
    Loading,
    /// Stream SSE aberto: eventos chegando ao vivo.
    Streaming(Box<Live>),
    Done(Box<Response>),
    Failed(String),
}

impl ResponseState {
    fn busy(&self) -> bool {
        matches!(self, ResponseState::Loading | ResponseState::Streaming(_))
    }
}

struct Live {
    status: u16,
    reason: String,
    http_version: String,
    headers: Vec<(String, String)>,
    events: Vec<SseEvent>,
    started: std::time::Instant,
    url: String,
    abort: tokio::task::AbortHandle,
}

impl Live {
    /// Resposta montada com o que chegou até agora (ao parar o stream).
    fn to_response(&self) -> Response {
        let mut body = String::new();
        for e in &self.events {
            if let Some(id) = &e.id {
                body.push_str(&format!("id: {id}\n"));
            }
            if e.event != "message" {
                body.push_str(&format!("event: {}\n", e.event));
            }
            for line in e.data.lines() {
                body.push_str(&format!("data: {line}\n"));
            }
            body.push('\n');
        }
        Response {
            status: self.status,
            reason: self.reason.clone(),
            http_version: self.http_version.clone(),
            headers: self.headers.clone(),
            body: body.into_bytes(),
            elapsed: self.started.elapsed(),
            url: self.url.clone(),
        }
    }
}

/// Estado de uma chamada gRPC.
enum GrpcState {
    Idle,
    /// Buscando o schema (reflection ou .proto).
    Loading,
    Calling,
    Done(Box<caffeine_grpc::Outcome>),
    Failed(String),
}

/// Estado da conexão WebSocket.
enum Conn {
    Idle,
    Connecting,
    Open(WsHandle),
    Closed,
}

/// Algo na request mudou: a barra lateral redesenha e o workspace salva.
pub struct RequestChanged;

/// O usuário pediu para enviar; o workspace responde com [`RequestView::send_with`],
/// passando as variáveis e a autenticação herdadas.
pub struct SendRequested;

/// Chegou uma resposta nova; o workspace grava no histórico.
pub struct ResponseReceived {
    pub method: String,
    pub response: Box<Response>,
}

/// Colaram um comando cURL na URL: o workspace troca a request pela convertida.
pub struct CurlPasted(pub Box<Request>);

/// Pedido do menu de histórico.
pub enum HistoryAction {
    Open(i64),
    Clear,
}

pub struct RequestView {
    pub id: ulid::Ulid,
    pub parent: Option<ulid::Ulid>,
    pub order: String,
    name: SharedString,
    method: Entity<SelectState<SearchableVec<&'static str>>>,
    url: Entity<InputState>,
    body: Entity<BodyEditor>,
    /// Um campo por `:nome` encontrado no path da URL, na ordem da URL.
    path_params: Vec<(String, Entity<InputState>)>,
    query: Entity<KvEditor>,
    headers: Entity<KvEditor>,
    auth: Entity<AuthEditor>,
    request_tab: usize,
    /// Tamanho da URL na última mudança, para reconhecer uma colagem.
    url_len: usize,
    response_tab: usize,
    response: ResponseState,
    response_body: Entity<EditorState>,
    /// Respostas anteriores desta request, da mais nova para a mais antiga.
    history: Vec<HistorySummary>,
    /// Quando a resposta na tela veio do histórico: quando ela foi recebida.
    from_history: Option<i64>,
    /// Eventos SSE da resposta mostrada (vazio se não for stream).
    events: Vec<SseEvent>,
    protocol: Protocol,
    grpc: Option<GrpcConfig>,
    /// Mensagem a enviar no WebSocket ou no gRPC.
    message: Entity<EditorState>,
    conn: Conn,
    /// Status e headers do handshake do WebSocket.
    conn_head: Option<(u16, Vec<(String, String)>)>,
    log: Vec<LogEntry>,
    /// Variáveis da última conexão, para resolver `{{ }}` nas mensagens.
    scope: Option<Scope>,
    grpc_methods: Entity<SelectState<SearchableVec<String>>>,
    grpc_schema: Option<std::sync::Arc<caffeine_grpc::Schema>>,
    grpc_infos: Vec<caffeine_grpc::MethodInfo>,
    grpc_state: GrpcState,
    /// O próximo envio só recarrega o schema, sem chamar o método.
    grpc_load_only: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<RequestChanged> for RequestView {}
impl EventEmitter<SendRequested> for RequestView {}
impl EventEmitter<ResponseReceived> for RequestView {}
impl EventEmitter<HistoryAction> for RequestView {}
impl EventEmitter<CurlPasted> for RequestView {}

impl RequestView {
    pub fn new(req: &Request, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let method_ix = METHODS
            .iter()
            .position(|m| *m == req.method.as_str())
            .unwrap_or(0);
        let method = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(METHODS.to_vec()),
                Some(IndexPath::new(method_ix)),
                window,
                cx,
            )
        });
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://api.exemplo.com/recurso")
                .default_value(req.url.clone())
        });
        let body = cx.new(|cx| BodyEditor::new(&req.body, window, cx));
        let query = cx.new(|cx| KvEditor::new(&req.query, "nome", "valor", window, cx));
        let headers = cx.new(|cx| KvEditor::new(&req.headers, "Header", "valor", window, cx));
        let auth = cx.new(|cx| AuthEditor::new(&req.auth, window, cx));
        let message_text = match &req.body {
            Body::Json { text } | Body::Raw { text, .. } => text.clone(),
            _ => String::new(),
        };
        let message = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .line_number(true)
                .placeholder("Mensagem (texto ou JSON)")
                .default_value(message_text)
        });
        let saved_method = req
            .grpc
            .as_ref()
            .map(|g| g.method.clone())
            .filter(|m| !m.is_empty());
        let grpc_methods = cx.new(|cx| {
            let items: Vec<String> = saved_method.iter().cloned().collect();
            let selected = saved_method.as_ref().map(|_| IndexPath::new(0));
            SelectState::new(SearchableVec::new(items), selected, window, cx).searchable(true)
        });
        let response_body = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .line_number(true)
                .soft_wrap(true)
        });

        let subs = vec![
            cx.subscribe_in(&method, window, |_, _, _: &SelectEvent<_>, _, cx| {
                cx.emit(RequestChanged);
                cx.notify();
            }),
            cx.subscribe_in(
                &url,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::PressEnter { .. } => {
                        if !this.try_curl(cx) {
                            this.send(window, cx)
                        }
                    }
                    InputEvent::Change => {
                        // Colou um cURL (o texto cresceu de uma vez): converte na hora.
                        // Digitando letra por letra, só converte no Enter.
                        let len = this.url.read(cx).value().len();
                        let pasted = len > this.url_len + 1;
                        this.url_len = len;
                        if pasted && this.try_curl(cx) {
                            return;
                        }
                        this.sync_path_params(&[], window, cx);
                        cx.emit(RequestChanged);
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(&body, window, |this, body, _: &BodyChanged, window, cx| {
                // GraphQL vai por POST: troca o método sozinho se ainda estiver em GET.
                let is_gql = matches!(body.read(cx).body(cx), caffeine_core::Body::Graphql { .. });
                if is_gql && this.method(cx) == Method::Get {
                    let ix = METHODS.iter().position(|m| *m == "POST").unwrap_or(1);
                    this.method.update(cx, |s, cx| {
                        s.set_selected_index(Some(IndexPath::new(ix)), window, cx)
                    });
                }
                cx.emit(RequestChanged);
                cx.notify();
            }),
            cx.subscribe(&auth, |_, _, _: &AuthChanged, cx| {
                cx.emit(RequestChanged);
                cx.notify();
            }),
            cx.subscribe_in(
                &message,
                window,
                |this, _, ev: &InputEvent, _, cx| match ev {
                    InputEvent::Change => cx.emit(RequestChanged),
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => this.send_message(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &grpc_methods,
                window,
                |this, _, ev: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if let SelectEvent::Confirm(Some(method)) = ev {
                        this.choose_grpc_method(method.clone(), window, cx);
                    }
                },
            ),
            cx.subscribe(&query, |_, _, _: &KvChanged, cx| cx.emit(RequestChanged)),
            cx.subscribe(&headers, |_, _, _: &KvChanged, cx| cx.emit(RequestChanged)),
        ];

        let mut this = Self {
            id: req.id,
            parent: req.parent,
            order: req.order.clone(),
            name: req.name.clone().into(),
            method,
            url,
            body,
            path_params: Vec::new(),
            query,
            headers,
            auth,
            request_tab: 0,
            url_len: req.url.len(),
            response_tab: 0,
            response: ResponseState::Empty,
            response_body,
            history: Vec::new(),
            from_history: None,
            events: Vec::new(),
            protocol: req.protocol,
            grpc: req.grpc.clone(),
            message,
            conn: Conn::Idle,
            conn_head: None,
            log: Vec::new(),
            scope: None,
            grpc_methods,
            grpc_schema: None,
            grpc_infos: Vec::new(),
            grpc_state: GrpcState::Idle,
            grpc_load_only: false,
            _subs: subs,
        };
        this.sync_path_params(&req.path_params, window, cx);
        this
    }

    /// Mantém um campo para cada `:nome` da URL, preservando valores já digitados.
    fn sync_path_params(
        &mut self,
        initial: &[KeyValue],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let names = caffeine_core::path_param_names(&self.url.read(cx).value());
        let mut old = std::mem::take(&mut self.path_params);
        for name in names {
            let entry = match old.iter().position(|(n, _)| *n == name) {
                Some(ix) => old.remove(ix),
                None => {
                    let value = initial
                        .iter()
                        .find(|kv| kv.key == name)
                        .map(|kv| kv.value.clone())
                        .unwrap_or_default();
                    let input: Entity<InputState> = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("valor")
                            .default_value(value)
                    });
                    self._subs
                        .push(cx.subscribe_in(&input, window, Self::on_input_changed));
                    (name, input)
                }
            };
            self.path_params.push(entry);
        }
    }

    pub fn name(&self) -> SharedString {
        self.name.clone()
    }

    pub fn protocol(&self) -> Protocol {
        self.protocol
    }

    pub fn method(&self, cx: &App) -> Method {
        self.method
            .read(cx)
            .selected_value()
            .map(|s| method_from_str(s))
            .unwrap_or(Method::Get)
    }

    /// Se a URL é um comando cURL, pede ao workspace para trocar a request.
    fn try_curl(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.url.read(cx).value().to_string();
        if !caffeine_import::looks_like_curl(&text) {
            return false;
        }
        match caffeine_import::parse_curl(&text) {
            Ok(req) => cx.emit(CurlPasted(Box::new(req))),
            Err(e) => {
                self.response = ResponseState::Failed(e.to_string());
                cx.notify();
            }
        }
        true
    }

    fn on_input_changed<E>(
        &mut self,
        _: &Entity<E>,
        ev: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(ev, InputEvent::Change) {
            cx.emit(RequestChanged);
        }
    }

    pub fn set_name(&mut self, name: String, cx: &mut Context<Self>) {
        self.name = name.into();
        cx.emit(RequestChanged);
        cx.notify();
    }

    /// Lê a tela e monta a request do modelo.
    pub fn to_request(&self, cx: &App) -> Request {
        Request {
            protocol: self.protocol,
            grpc: self.grpc.clone(),
            id: self.id,
            parent: self.parent,
            order: self.order.clone(),
            name: self.name.to_string(),
            method: self.method(cx),
            url: self.url.read(cx).value().to_string(),
            path_params: self
                .path_params
                .iter()
                .map(|(name, input)| KeyValue {
                    key: name.clone(),
                    value: input.read(cx).value().to_string(),
                    enabled: true,
                })
                .collect(),
            query: self.query.read(cx).items(cx),
            headers: self.headers.read(cx).items(cx),
            body: if self.protocol.is_http() {
                self.body.read(cx).body(cx)
            } else {
                Body::Json {
                    text: self.message.read(cx).value().to_string(),
                }
            },
            auth: self.auth.read(cx).auth(cx),
        }
    }

    /// Conectando, conectado ou esperando resposta: o botão principal não envia de novo.
    fn busy(&self) -> bool {
        self.response.busy()
            || matches!(self.conn, Conn::Connecting | Conn::Open(_))
            || matches!(self.grpc_state, GrpcState::Loading | GrpcState::Calling)
    }

    pub fn send(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if !self.busy() {
            cx.emit(SendRequested);
        }
    }

    pub fn send_with(
        &mut self,
        scope: Scope,
        inherited_auth: Auth,
        folders: &[caffeine_core::Folder],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy() {
            return;
        }
        let mut req = self.to_request(cx);
        req.headers = caffeine_core::merge_headers(req.parent, folders, &req.headers);
        if !self.protocol.is_http() {
            // A mensagem é resolvida na hora de enviar, não na conexão.
            req.body = Body::None;
            match caffeine_core::resolve(&req, &scope, &inherited_auth) {
                Ok(r) => {
                    self.scope = Some(scope);
                    match self.protocol {
                        Protocol::WebSocket => self.connect_ws(r, window, cx),
                        _ => self.call_grpc(r, window, cx),
                    }
                }
                Err(e) => {
                    self.log
                        .push(LogEntry::new(Dir::Error, e.to_string(), Default::default()));
                    cx.notify();
                }
            }
            return;
        }
        let resolved = match caffeine_core::resolve(&req, &scope, &inherited_auth) {
            Ok(r) => r,
            Err(e) => {
                self.response = ResponseState::Failed(e.to_string());
                cx.notify();
                return;
            }
        };
        self.response = ResponseState::Loading;
        cx.notify();
        let method = resolved.method.as_str().to_string();

        let url = resolved.url.clone();
        let (ptx, mut prx) = tokio::sync::mpsc::unbounded_channel::<Progress>();
        let (rx, abort) = runtime::spawn_abortable(async move {
            let client = Client::new(&Settings::default())?;
            client.send_with_progress(&resolved, Some(ptx)).await
        });
        let started = std::time::Instant::now();
        // Avisos ao vivo: headers e eventos SSE.
        cx.spawn_in(window, async move |this, cx| {
            while let Some(p) = prx.recv().await {
                let alive = this.update_in(cx, |this, _, cx| {
                    match p {
                        Progress::Head {
                            status,
                            reason,
                            http_version,
                            headers,
                        } => {
                            let ct = headers
                                .iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                                .map(|(_, v)| v.as_str());
                            if caffeine_http::is_event_stream(ct) {
                                this.response = ResponseState::Streaming(Box::new(Live {
                                    status,
                                    reason,
                                    http_version,
                                    headers,
                                    events: vec![],
                                    started,
                                    url: url.clone(),
                                    abort: abort.clone(),
                                }));
                                this.response_tab = 0;
                            }
                        }
                        Progress::Event(ev) => {
                            if let ResponseState::Streaming(live) = &mut this.response {
                                live.events.push(ev);
                            }
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result: Option<Result<Response, HttpError>> = rx.await.ok();
            let _ = this.update_in(cx, |this, window, cx| {
                // Parado pelo usuário: fica o que chegou até ali.
                let result = match (result, &this.response) {
                    (Some(r), _) => r,
                    (None, ResponseState::Streaming(live)) => Ok(live.to_response()),
                    (None, _) => Err(HttpError::Other("envio cancelado".into())),
                };
                match result {
                    Ok(res) => {
                        cx.emit(ResponseReceived {
                            method: method.clone(),
                            response: Box::new(res.clone()),
                        });
                        this.show_response(res, None, window, cx);
                    }
                    Err(e) => {
                        this.response = ResponseState::Failed(e.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn connect_ws(
        &mut self,
        r: caffeine_core::ResolvedRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.conn = Conn::Connecting;
        self.conn_head = None;
        self.log.clear();
        self.response_tab = 0;
        self.log.push(LogEntry::new(
            Dir::Info,
            format!("Conectando a {}…", r.url),
            Default::default(),
        ));
        cx.notify();
        let (etx, mut erx) = tokio::sync::mpsc::unbounded_channel();
        let rx = runtime::spawn(async move { ws::connect(&r.url, &r.headers, etx).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let ok = this
                .update(cx, |this, cx| {
                    let ok = match result {
                        Ok(Ok(handle)) => {
                            this.conn = Conn::Open(handle);
                            true
                        }
                        Ok(Err(e)) => {
                            this.conn = Conn::Closed;
                            this.log
                                .push(LogEntry::new(Dir::Error, e, Default::default()));
                            false
                        }
                        Err(_) => {
                            this.conn = Conn::Closed;
                            false
                        }
                    };
                    cx.notify();
                    ok
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            while let Some(ev) = erx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    this.on_ws_event(ev);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn call_grpc(
        &mut self,
        r: caffeine_core::ResolvedRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let load_only = std::mem::take(&mut self.grpc_load_only);
        let method = self
            .grpc
            .as_ref()
            .map(|g| g.method.clone())
            .unwrap_or_default();
        let proto = self.grpc.as_ref().and_then(|g| g.proto.clone());
        let raw = self.message.read(cx).value().to_string();
        let json = match &self.scope {
            Some(scope) => caffeine_core::interpolate(&raw, scope),
            None => Ok(raw),
        };
        let json = match json {
            Ok(j) => j,
            Err(e) => {
                self.grpc_state = GrpcState::Failed(e.to_string());
                cx.notify();
                return;
            }
        };
        let cached = self.grpc_schema.clone().filter(|_| !load_only);
        self.grpc_state = if cached.is_some() {
            GrpcState::Calling
        } else {
            GrpcState::Loading
        };
        self.log.clear();
        self.response_tab = 0;
        cx.notify();

        let (mtx, mut mrx) = tokio::sync::mpsc::unbounded_channel();
        let (target, metadata) = (r.url, r.headers);
        let rx = runtime::spawn(async move {
            use caffeine_grpc::Schema;
            let schema = match cached {
                Some(s) => s,
                None => std::sync::Arc::new(match proto {
                    Some(p) => Schema::from_proto_file(std::path::Path::new(&p))?,
                    None => Schema::from_reflection(&target, &metadata).await?,
                }),
            };
            let known = schema.methods().iter().any(|m| m.full_name == method);
            if load_only || !known {
                return Ok((schema, Ok(None)));
            }
            // O schema fica mesmo se a chamada falhar.
            let out = caffeine_grpc::call(&target, &schema, &method, &json, &metadata, mtx)
                .await
                .map(Some);
            Ok::<_, caffeine_grpc::GrpcError>((schema, out))
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Some(m) = mrx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    this.log.push(LogEntry::new(Dir::Received, m.json, m.at));
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(Ok((schema, outcome))) => {
                        let fresh = this.grpc_schema.is_none()
                            || !std::sync::Arc::ptr_eq(this.grpc_schema.as_ref().unwrap(), &schema);
                        this.grpc_schema = Some(schema.clone());
                        if fresh {
                            this.set_grpc_methods(schema.methods(), window, cx);
                        }
                        match outcome {
                            Err(e) => this.grpc_state = GrpcState::Failed(e.to_string()),
                            Ok(Some(out)) => {
                                if !out.ok() {
                                    let at = out.elapsed;
                                    let text = if out.message.is_empty() {
                                        out.code_name.clone()
                                    } else {
                                        format!("{}: {}", out.code_name, out.message)
                                    };
                                    this.log.push(LogEntry::new(Dir::Error, text, at));
                                }
                                this.grpc_state = GrpcState::Done(Box::new(out));
                            }
                            Ok(None) => {
                                let n = this.grpc_infos.len();
                                this.log.push(LogEntry::new(
                                    Dir::Info,
                                    format!(
                                        "{n} {} encontrados. Escolha um e clique em Chamar.",
                                        if n == 1 { "método" } else { "métodos" }
                                    ),
                                    Default::default(),
                                ));
                                this.grpc_state = GrpcState::Idle;
                            }
                        }
                    }
                    Ok(Err(e)) => this.grpc_state = GrpcState::Failed(e.to_string()),
                    Err(_) => this.grpc_state = GrpcState::Failed("chamada cancelada".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Troca a lista de métodos. Sem método escolhido, já escolhe o primeiro.
    fn set_grpc_methods(
        &mut self,
        infos: Vec<caffeine_grpc::MethodInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let names: Vec<String> = infos.iter().map(|m| m.full_name.clone()).collect();
        self.grpc_infos = infos;
        let current = self
            .grpc
            .as_ref()
            .map(|g| g.method.clone())
            .unwrap_or_default();
        let pick = names
            .iter()
            .position(|n| *n == current)
            .or((!names.is_empty()).then_some(0));
        let first = pick.map(|ix| names[ix].clone());
        self.grpc_methods.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(names), window, cx);
            s.set_selected_index(pick.map(IndexPath::new), window, cx);
        });
        if let Some(m) = first
            && m != current
        {
            self.choose_grpc_method(m, window, cx);
        }
    }

    fn choose_grpc_method(&mut self, method: String, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = self.grpc.get_or_insert_with(Default::default);
        if cfg.method == method {
            return;
        }
        cfg.method = method.clone();
        // Mensagem vazia ou "{}": preenche com o modelo do tipo de entrada.
        let current = self.message.read(cx).value().trim().to_string();
        if (current.is_empty() || current == "{}")
            && let Some(t) = self
                .grpc_schema
                .as_ref()
                .and_then(|s| s.template(&method).ok())
        {
            self.message.update(cx, |m, cx| m.set_value(t, window, cx));
        }
        cx.emit(RequestChanged);
        cx.notify();
    }

    /// Troca a fonte do schema e recarrega os métodos.
    fn set_grpc_source(&mut self, proto: Option<String>, cx: &mut Context<Self>) {
        self.grpc.get_or_insert_with(Default::default).proto = proto;
        self.grpc_schema = None;
        self.grpc_load_only = true;
        cx.emit(RequestChanged);
        cx.emit(SendRequested);
        cx.notify();
    }

    fn pick_proto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Usar este .proto".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(p) = paths.first() {
                        this.set_grpc_source(Some(p.display().to_string()), cx);
                    }
                }
                Ok(Ok(None)) => {}
                _ => {
                    this.grpc_state =
                        GrpcState::Failed("O seletor de arquivos do sistema não abriu.".into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn on_ws_event(&mut self, ev: WsEvent) {
        match ev {
            WsEvent::Open { status, headers } => {
                self.log.push(LogEntry::new(
                    Dir::Info,
                    format!("Conectado ({status} Switching Protocols)"),
                    Default::default(),
                ));
                self.conn_head = Some((status, headers));
            }
            WsEvent::Message {
                dir,
                text,
                binary,
                at,
            } => {
                let dir = match dir {
                    ws::Direction::Sent => Dir::Sent,
                    ws::Direction::Received => Dir::Received,
                };
                let text = if binary {
                    format!("(binário) {text}")
                } else {
                    text
                };
                self.log.push(LogEntry::new(dir, text, at));
            }
            WsEvent::Closed { code, reason, at } => {
                self.conn = Conn::Closed;
                let code = code.map(|c| format!(" · código {c}")).unwrap_or_default();
                let reason = if reason.is_empty() {
                    String::new()
                } else {
                    format!(" · {reason}")
                };
                self.log.push(LogEntry::new(
                    Dir::Info,
                    format!("Desconectado{code}{reason}"),
                    at,
                ));
            }
            WsEvent::Error(e) => {
                let at = self.log.last().map(|l| l.at).unwrap_or_default();
                self.log.push(LogEntry::new(Dir::Error, e, at));
            }
        }
    }

    /// Envia a mensagem do editor (WebSocket aberto) ou faz a chamada (gRPC).
    fn send_message(&mut self, cx: &mut Context<Self>) {
        match self.protocol {
            Protocol::WebSocket => {
                let Conn::Open(handle) = &self.conn else {
                    return;
                };
                let raw = self.message.read(cx).value().to_string();
                let text = match &self.scope {
                    Some(scope) => caffeine_core::interpolate(&raw, scope),
                    None => Ok(raw),
                };
                match text {
                    Ok(text) => {
                        handle.send(text);
                    }
                    Err(e) => {
                        let at = self.log.last().map(|l| l.at).unwrap_or_default();
                        self.log.push(LogEntry::new(Dir::Error, e.to_string(), at));
                        cx.notify();
                    }
                }
            }
            Protocol::Grpc => cx.emit(SendRequested),
            Protocol::Http => {}
        }
    }

    fn disconnect(&mut self) {
        if let Conn::Open(handle) = &self.conn {
            handle.close();
        }
    }

    /// Fecha o stream SSE aberto.
    fn stop(&mut self) {
        if let ResponseState::Streaming(live) = &self.response {
            live.abort.abort();
        }
    }

    /// Mostra uma resposta, nova ou do histórico (`sent_at_ms`).
    pub fn show_response(
        &mut self,
        res: Response,
        sent_at_ms: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = res.pretty_body();
        let lang = if res.is_json() { "json" } else { "text" };
        self.response_body.update(cx, |state, cx| {
            state.set_highlighter(lang, cx);
            state.set_value(text, window, cx);
        });
        let events = res.events();
        if !events.is_empty() && self.events.is_empty() {
            self.response_tab = 0;
        }
        // Eventos ao vivo guardam o instante de chegada; os do corpo não.
        self.events = match &self.response {
            ResponseState::Streaming(live) if live.events.len() == events.len() => {
                live.events.clone()
            }
            _ => events,
        };
        if self.events.is_empty() && self.response_tab > 1 {
            self.response_tab = 0;
        }
        self.response = ResponseState::Done(Box::new(res));
        self.from_history = sent_at_ms;
        cx.notify();
    }

    pub fn set_history(&mut self, history: Vec<HistorySummary>, cx: &mut Context<Self>) {
        self.history = history;
        if self.history.is_empty() {
            self.from_history = None;
        }
        cx.notify();
    }

    pub fn clear_response(&mut self, cx: &mut Context<Self>) {
        self.response = ResponseState::Empty;
        self.from_history = None;
        cx.notify();
    }

    /// Botão "Histórico" com as respostas anteriores. Fica à direita no cabeçalho da resposta.
    fn history_button(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.history.is_empty() {
            return div().into_any_element();
        }
        let items = self.history.clone();
        let current = self.from_history;
        let view = cx.entity().downgrade();
        let muted = cx.theme().muted_foreground;
        Button::new("history")
            .ghost()
            .small()
            .label(format!("Histórico ({})", items.len()))
            .text_color(muted)
            .dropdown_menu(move |mut menu, _, _| {
                let now = now_ms();
                for (ix, h) in items.iter().enumerate() {
                    let label = format!(
                        "{}  {}  ·  {}  ·  {}",
                        if Some(h.sent_at_ms) == current || (current.is_none() && ix == 0) {
                            "●"
                        } else {
                            "  "
                        },
                        h.status,
                        human_duration(std::time::Duration::from_millis(h.elapsed_ms)),
                        relative_time(now, h.sent_at_ms),
                    );
                    let (view, id) = (view.clone(), h.id);
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |_, cx| cx.emit(HistoryAction::Open(id)));
                    }));
                }
                let view = view.clone();
                menu.separator()
                    .item(PopupMenuItem::new("Limpar histórico").danger().on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |_, cx| cx.emit(HistoryAction::Clear));
                        },
                    ))
            })
            .into_any_element()
    }

    /// Barra única: método, URL e Enviar numa faixa contínua, sem caixas separadas.
    fn render_url_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (tag, color) = theme::request_tag(self.protocol, self.method(cx));
        let loading = self.response.busy()
            || matches!(self.conn, Conn::Connecting)
            || matches!(self.grpc_state, GrpcState::Loading | GrpcState::Calling);
        // "Parar" vale para SSE e para fechar o WebSocket.
        let streaming = matches!(self.response, ResponseState::Streaming(_))
            || matches!(self.conn, Conn::Open(_));
        let (go, going, stop) = match self.protocol {
            Protocol::Http => ("Enviar", "Enviando…", "Parar"),
            Protocol::WebSocket => ("Conectar", "Conectando…", "Desconectar"),
            Protocol::Grpc if matches!(self.grpc_state, GrpcState::Loading) => {
                ("Chamar", "Buscando…", "Parar")
            }
            Protocol::Grpc => ("Chamar", "Chamando…", "Parar"),
        };
        let http = self.protocol.is_http();
        let t = cx.theme();
        let (border, divider, bar_bg, hover_bg) =
            (t.border, t.input, t.secondary, t.secondary_hover);
        div()
            .h_flex()
            .h(px(48.))
            .flex_shrink_0()
            .items_center()
            .bg(bar_bg)
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .h(px(48.))
                    .w(px(112.))
                    .flex_shrink_0()
                    .h_flex()
                    .items_center()
                    .px_1()
                    .border_r_1()
                    .border_color(divider)
                    .text_color(color)
                    .font_weight(FontWeight::BOLD)
                    .hover(|s| s.bg(hover_bg))
                    .when(http, |d| {
                        d.child(
                            // O Select ocupa toda a altura do pai; uma caixa de 32 px o centraliza.
                            div().w_full().h(px(32.)).child(
                                Select::new(&self.method)
                                    .id("method")
                                    .appearance(false)
                                    .menu_width(px(140.))
                                    .w_full()
                                    .h(px(32.)),
                            ),
                        )
                    })
                    .when(!http, |d| d.justify_center().child(tag)),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .h_flex()
                    .items_center()
                    .px_1()
                    .child(Input::new(&self.url).appearance(false)),
            )
            .child(
                div()
                    .id("send")
                    .h_full()
                    .w(px(if http { 104. } else { 120. }))
                    .flex_shrink_0()
                    .h_flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::brand())
                    .text_color(black())
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .when(!loading || streaming, |d| d.hover(|s| s.opacity(0.85)))
                    .when(loading && !streaming, |d| d.opacity(0.6))
                    .child(if streaming {
                        stop
                    } else if loading {
                        going
                    } else {
                        go
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        if matches!(this.response, ResponseState::Streaming(_)) {
                            this.stop()
                        } else if matches!(this.conn, Conn::Open(_)) {
                            this.disconnect()
                        } else {
                            this.send(window, cx)
                        }
                    })),
            )
    }

    fn render_request_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let q = self.query.read(cx).active_count(cx);
        let h = self.headers.read(cx).active_count(cx);
        let body_label = self.body.read(cx).label(cx);
        let own_auth = self.auth.read(cx).is_own(cx);
        let count = |label: &str, n: usize| {
            if n == 0 {
                label.to_string()
            } else {
                format!("{label} ({n})")
            }
        };
        let content = match self.request_tab {
            0 if !self.protocol.is_http() => self.render_message_tab(cx),
            0 => div()
                .size_full()
                .child(self.body.clone())
                .into_any_element(),
            1 => {
                let muted = cx.theme().muted_foreground;
                let section = |title: &'static str| {
                    div()
                        .px_3()
                        .pt_3()
                        .pb_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child(title)
                };
                div()
                    .id("params")
                    .size_full()
                    .overflow_y_scroll()
                    .v_flex()
                    .when(!self.path_params.is_empty(), |d| {
                        d.child(section("PATH"))
                            .child(div().v_flex().gap_1().px_2().children(
                                self.path_params.iter().map(|(name, input)| {
                                    div()
                                        .h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .w(px(160.))
                                                .flex_shrink_0()
                                                .pl_1()
                                                .text_sm()
                                                .font_family("monospace")
                                                .child(format!(":{name}")),
                                        )
                                        .child(div().flex_1().child(Input::new(input).small()))
                                }),
                            ))
                    })
                    .child(section("QUERY"))
                    .child(self.query.clone())
                    .into_any_element()
            }
            2 => div()
                .size_full()
                .child(self.headers.clone())
                .into_any_element(),
            _ => div()
                .size_full()
                .child(self.auth.clone())
                .into_any_element(),
        };
        // gRPC não tem query: as abas pulam "Params", e headers viram metadata.
        let grpc = self.protocol == Protocol::Grpc;
        let ids: &'static [usize] = if grpc { &[0, 2, 3] } else { &[0, 1, 2, 3] };
        let label = |id: usize| match id {
            0 if !self.protocol.is_http() => "Mensagem".to_string(),
            0 if body_label.is_some() => "Body ●".to_string(),
            0 => "Body".to_string(),
            1 => count("Params", q + self.path_params.len()),
            2 => count(if grpc { "Metadata" } else { "Headers" }, h),
            _ => if own_auth { "Auth ●" } else { "Auth" }.to_string(),
        };
        div()
            .v_flex()
            .size_full()
            .child(self.render_url_bar(cx))
            .when(grpc, |d| d.child(self.render_grpc_bar(cx)))
            .child(
                TabBar::new("request-tabs")
                    .selected_index(ids.iter().position(|i| *i == self.request_tab).unwrap_or(0))
                    .children(ids.iter().map(|id| Tab::new().label(label(*id))))
                    .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                        this.request_tab = ids[*ix];
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_h_0().child(content))
    }

    /// Editor da mensagem com o botão de enviar embaixo (WebSocket e gRPC).
    fn render_message_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = match self.protocol {
            Protocol::WebSocket => matches!(self.conn, Conn::Open(_)),
            _ => !self.busy(),
        };
        let (hint, label) = match self.protocol {
            Protocol::WebSocket if open => (
                "Ctrl+Enter envia · aceita {{ variáveis }}",
                "Enviar mensagem",
            ),
            Protocol::WebSocket => ("Conecte para enviar mensagens", "Enviar mensagem"),
            _ => ("Ctrl+Enter chama o método · JSON da mensagem", "Chamar"),
        };
        let t = cx.theme();
        div()
            .v_flex()
            .size_full()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(&self.message).h_full().bordered(false)),
            )
            .child(
                div()
                    .h_flex()
                    .h(px(44.))
                    .flex_shrink_0()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .border_t_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(hint),
                    )
                    .child(
                        Button::new("send-message")
                            .primary()
                            .small()
                            .label(label)
                            .disabled(!open)
                            .on_click(cx.listener(|this, _, _, cx| this.send_message(cx))),
                    ),
            )
            .into_any_element()
    }

    /// Faixa do gRPC: método escolhido, tipo de chamada e de onde vem o schema.
    fn render_grpc_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, border, secondary) = (t.muted_foreground, t.border, t.secondary);
        let method = self
            .grpc
            .as_ref()
            .map(|g| g.method.clone())
            .unwrap_or_default();
        let kind = self
            .grpc_infos
            .iter()
            .find(|m| m.full_name == method)
            .map(|m| m.kind());
        let proto = self.grpc.as_ref().and_then(|g| g.proto.clone());
        let source = match &proto {
            Some(p) => std::path::Path::new(p)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.clone()),
            None => "reflection do servidor".into(),
        };
        div()
            .h_flex()
            .h(px(44.))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(
                div().flex_1().min_w_0().h_flex().child(
                    Select::new(&self.grpc_methods)
                        .id("grpc-method")
                        .small()
                        .placeholder("Clique em Chamar para buscar os métodos")
                        .search_placeholder("Buscar método")
                        .menu_width(px(420.))
                        .w_full(),
                ),
            )
            .children(kind.map(|k| {
                div()
                    .flex_shrink_0()
                    .px_1p5()
                    .rounded_sm()
                    .bg(secondary)
                    .text_xs()
                    .text_color(muted)
                    .child(k)
            }))
            .child(
                Button::new("grpc-source")
                    .ghost()
                    .small()
                    .label(source)
                    .text_color(muted)
                    .tooltip("De onde vêm os serviços e tipos")
                    .dropdown_menu({
                        let view = cx.entity().downgrade();
                        let has_proto = proto.is_some();
                        move |menu, _, _| {
                            let (a, b, c) = (view.clone(), view.clone(), view.clone());
                            menu.item(PopupMenuItem::new("Usar arquivo .proto…").on_click(
                                move |_, window, cx| {
                                    let _ = a.update(cx, |this, cx| this.pick_proto(window, cx));
                                },
                            ))
                            .item(
                                PopupMenuItem::new("Usar reflection do servidor")
                                    .checked(!has_proto)
                                    .on_click(move |_, _, cx| {
                                        let _ =
                                            b.update(cx, |this, cx| this.set_grpc_source(None, cx));
                                    }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new("Recarregar métodos").on_click(
                                    move |_, _, cx| {
                                        let _ = c.update(cx, |this, cx| {
                                            let proto =
                                                this.grpc.as_ref().and_then(|g| g.proto.clone());
                                            this.set_grpc_source(proto, cx)
                                        });
                                    },
                                ),
                            )
                        }
                    }),
            )
            .into_any_element()
    }

    fn render_grpc_response(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, border, secondary) = (t.muted_foreground, t.border, t.secondary);
        let chip = |label: String, bg: Hsla| {
            div()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .bg(bg)
                .text_color(white())
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label)
        };
        let stat = |s: String| div().text_sm().text_color(muted).child(s);
        let count = LogEntry::count_messages(&self.log);
        let mut header = div()
            .h_flex()
            .h(px(48.))
            .flex_shrink_0()
            .bg(secondary)
            .px_3()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(border);
        let (headers, trailers) = match &self.grpc_state {
            GrpcState::Done(out) => (out.headers.clone(), out.trailers.clone()),
            _ => (vec![], vec![]),
        };
        header = match &self.grpc_state {
            GrpcState::Idle => header.child(stat("Pronto para chamar".into())),
            GrpcState::Loading => header.child(stat("Buscando métodos…".into())),
            GrpcState::Calling => header.child(stat(format!("Chamando… {count} recebidas"))),
            GrpcState::Failed(_) => header.child(chip("Erro".into(), theme::error())),
            GrpcState::Done(out) => header
                .child(chip(
                    format!("{} {}", out.code, out.code_name),
                    if out.ok() {
                        theme::connected()
                    } else {
                        theme::error()
                    },
                ))
                .child(stat(human_duration(out.elapsed)))
                .child(stat(match out.messages {
                    1 => "1 mensagem".into(),
                    n => format!("{n} mensagens"),
                })),
        };
        if let GrpcState::Failed(msg) = &self.grpc_state {
            return div()
                .v_flex()
                .size_full()
                .child(header)
                .child(
                    div()
                        .p_4()
                        .text_sm()
                        .text_color(theme::error())
                        .child(msg.clone()),
                )
                .into_any_element();
        }
        let content = match self.response_tab {
            0 => render_log(&self.log, "Escolha o método e clique em Chamar", cx),
            1 => render_headers(&headers, cx),
            _ => render_headers(&trailers, cx),
        };
        div()
            .v_flex()
            .size_full()
            .child(header)
            .child(
                TabBar::new("grpc-tabs")
                    .selected_index(self.response_tab.min(2))
                    .children([
                        Tab::new().label(format!("Mensagens ({count})")),
                        Tab::new().label(format!("Headers ({})", headers.len())),
                        Tab::new().label(format!("Trailers ({})", trailers.len())),
                    ])
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.response_tab = *ix;
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }

    fn render_connection(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, border, secondary) = (t.muted_foreground, t.border, t.secondary);
        let (label, color) = match &self.conn {
            Conn::Idle => ("Desconectado", muted),
            Conn::Connecting => ("Conectando…", theme::brand()),
            Conn::Open(_) => ("Conectado", theme::connected()),
            Conn::Closed => ("Desconectado", muted),
        };
        let open = matches!(self.conn, Conn::Open(_));
        let count = LogEntry::count_messages(&self.log);
        let headers = self
            .conn_head
            .as_ref()
            .map(|(_, h)| h.clone())
            .unwrap_or_default();
        let content = if self.response_tab == 0 {
            render_log(&self.log, "Conecte para trocar mensagens", cx)
        } else {
            render_headers(&headers, cx)
        };
        div()
            .v_flex()
            .size_full()
            .child(
                div()
                    .h_flex()
                    .h(px(48.))
                    .flex_shrink_0()
                    .bg(secondary)
                    .px_3()
                    .gap_3()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .h_flex()
                            .gap_1p5()
                            .items_center()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .when(open, |d| d.bg(color).text_color(white()))
                            .when(!open, |d| {
                                d.border_1().border_color(border).text_color(color)
                            })
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label),
                    )
                    .child(div().text_sm().text_color(muted).child(match count {
                        0 => "nenhuma mensagem".to_string(),
                        1 => "1 mensagem".to_string(),
                        n => format!("{n} mensagens"),
                    }))
                    .child(div().flex_1())
                    .when(!self.log.is_empty(), |d| {
                        d.child(
                            Button::new("clear-log")
                                .ghost()
                                .small()
                                .label("Limpar")
                                .text_color(muted)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.log.clear();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                TabBar::new("connection-tabs")
                    .selected_index(self.response_tab.min(1))
                    .children([
                        Tab::new().label(format!("Mensagens ({count})")),
                        Tab::new().label(format!("Headers ({})", headers.len())),
                    ])
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.response_tab = *ix;
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }

    fn render_response(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.protocol {
            Protocol::WebSocket => return self.render_connection(cx),
            Protocol::Grpc => return self.render_grpc_response(cx),
            Protocol::Http => {}
        }
        self.render_http_response(cx).into_any_element()
    }

    fn render_http_response(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let header = div()
            .h_flex()
            .h(px(48.))
            .flex_shrink_0()
            .bg(cx.theme().secondary)
            .px_3()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(border);
        let history = self.history_button(cx);
        match &self.response {
            ResponseState::Empty => div()
                .v_flex()
                .size_full()
                .child(header.child(div().flex_1()).child(history))
                .child(
                    div()
                        .flex_1()
                        .v_flex()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .text_color(muted)
                        .child(div().text_lg().text_color(theme::brand()).child("☕"))
                        .child("Envie a request para ver a resposta")
                        .child(div().text_xs().child("Enter na URL também envia")),
                )
                .into_any_element(),
            ResponseState::Loading => div()
                .v_flex()
                .size_full()
                .child(header.child(div().text_color(muted).child("Aguardando resposta…")))
                .into_any_element(),
            ResponseState::Failed(msg) => div()
                .v_flex()
                .size_full()
                .child(
                    header
                        .child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme::error())
                                .text_color(white())
                                .text_sm()
                                .child("Erro"),
                        )
                        .child(div().flex_1())
                        .child(history),
                )
                .child(div().p_3().text_color(theme::error()).child(msg.clone()))
                .into_any_element(),
            ResponseState::Streaming(live) => {
                let badge = div()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .bg(theme::status_color(live.status))
                    .text_color(white())
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} {}", live.status, live.reason));
                let live_chip = div()
                    .h_flex()
                    .gap_1p5()
                    .items_center()
                    .text_sm()
                    .text_color(theme::brand())
                    .child(div().size(px(8.)).rounded_full().bg(theme::brand()))
                    .child(format!("ao vivo · {} eventos", live.events.len()));
                div()
                    .v_flex()
                    .size_full()
                    .child(header.child(badge).child(live_chip))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(render_events(&live.events, true, cx)),
                    )
                    .into_any_element()
            }
            ResponseState::Done(res) => {
                let badge = div()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .bg(theme::status_color(res.status))
                    .text_color(white())
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} {}", res.status, res.reason));
                let stat = |s: String| {
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .bg(cx.theme().secondary)
                        .text_sm()
                        .child(s)
                };
                let sse = !self.events.is_empty() || res.is_sse();
                let (body_tab, headers_tab) = if sse { (1, 2) } else { (0, 1) };
                let content = if sse && self.response_tab == 0 {
                    render_events(&self.events, false, cx)
                } else if self.response_tab == body_tab {
                    div()
                        .size_full()
                        .child(
                            Editor::new(&self.response_body)
                                .h_full()
                                .readonly(true)
                                .bordered(false),
                        )
                        .into_any_element()
                } else {
                    render_headers(&res.headers, cx)
                };
                let when = self.from_history.map(|t| {
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("recebida {}", relative_time(now_ms(), t)))
                });
                div()
                    .v_flex()
                    .size_full()
                    .child(
                        header
                            .child(badge)
                            .child(stat(human_duration(res.elapsed)))
                            .child(stat(human_size(res.body.len())))
                            .children(when)
                            .child(div().flex_1())
                            .child(history),
                    )
                    .child(
                        TabBar::new("response-tabs")
                            .selected_index(self.response_tab.min(headers_tab))
                            .children(
                                sse.then(|| {
                                    Tab::new().label(format!("Eventos ({})", self.events.len()))
                                })
                                .into_iter()
                                .chain([
                                    Tab::new().label("Corpo"),
                                    Tab::new().label(format!("Headers ({})", res.headers.len())),
                                ]),
                            )
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                this.response_tab = *ix;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().min_h_0().child(content))
                    .into_any_element()
            }
        }
    }
}

impl Render for RequestView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_resizable("request-response")
            .child(resizable_panel().child(self.render_request_tabs(cx)))
            .child(resizable_panel().child(self.render_response(cx)))
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// "agora", "há 5 min", "há 2 h", "há 3 dias".
pub fn relative_time(now_ms: i64, then_ms: i64) -> String {
    let secs = (now_ms - then_ms).max(0) / 1000;
    match secs {
        0..60 => "agora".into(),
        60..3600 => format!("há {} min", secs / 60),
        3600..86_400 => format!("há {} h", secs / 3600),
        _ => {
            let days = secs / 86_400;
            if days == 1 {
                "há 1 dia".into()
            } else {
                format!("há {days} dias")
            }
        }
    }
}

/// Tabela de headers (ou metadata) de uma resposta.
fn render_headers(headers: &[(String, String)], cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    div()
        .id("response-headers")
        .size_full()
        .overflow_y_scroll()
        .p_3()
        .v_flex()
        .gap_1()
        .children(headers.iter().map(|(k, v)| {
            div()
                .h_flex()
                .gap_3()
                .text_sm()
                .child(
                    div()
                        .w(px(200.))
                        .flex_shrink_0()
                        .text_color(muted)
                        .child(k.clone()),
                )
                .child(div().flex_1().child(v.clone()))
        }))
        .into_any_element()
}

/// Lista de eventos SSE: instante de chegada, tipo e dados (JSON formatado).
fn render_events(events: &[SseEvent], live: bool, cx: &App) -> AnyElement {
    let t = cx.theme();
    let (muted, border, chip_bg) = (t.muted_foreground, t.border, t.secondary);
    if events.is_empty() {
        return div()
            .p_4()
            .text_sm()
            .text_color(muted)
            .child(if live {
                "Conectado. Esperando o primeiro evento…"
            } else {
                "Nenhum evento."
            })
            .into_any_element();
    }
    div()
        .id("sse-events")
        .size_full()
        .overflow_y_scroll()
        .v_flex()
        .children(events.iter().enumerate().map(|(ix, e)| {
            let data = serde_json::from_str::<serde_json::Value>(&e.data)
                .ok()
                .filter(|v| v.is_object() || v.is_array())
                .and_then(|v| serde_json::to_string_pretty(&v).ok())
                .unwrap_or_else(|| e.data.clone());
            div()
                .id(("sse", ix))
                .h_flex()
                .items_start()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(border.opacity(0.6))
                .child(
                    div()
                        .w(px(64.))
                        .flex_shrink_0()
                        .text_xs()
                        .font_family("monospace")
                        .text_color(muted)
                        .child(if e.at.is_zero() {
                            format!("#{}", ix + 1)
                        } else {
                            format!("+{}", human_duration(e.at))
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px_1p5()
                        .rounded_sm()
                        .bg(if e.event == "message" {
                            chip_bg
                        } else {
                            theme::brand().opacity(0.25)
                        })
                        .text_xs()
                        .child(e.event.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_family("monospace")
                        .child(data),
                )
        }))
        .into_any_element()
}

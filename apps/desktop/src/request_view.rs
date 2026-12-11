//! Uma request aberta: barra de URL, abas da request e painel de resposta.

use caffeine_core::{Auth, KeyValue, Method, Request, Scope};
use caffeine_http::{Client, HttpError, Response, Settings, human_duration, human_size};
use caffeine_store::HistorySummary;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};

use crate::auth_editor::{AuthChanged, AuthEditor};
use crate::body_editor::{BodyChanged, BodyEditor};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, IndexPath, Sizable, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::kv_editor::{KvChanged, KvEditor};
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
    Done(Box<Response>),
    Failed(String),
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
            cx.subscribe(&body, |_, _, _: &BodyChanged, cx| {
                cx.emit(RequestChanged);
                cx.notify();
            }),
            cx.subscribe(&auth, |_, _, _: &AuthChanged, cx| {
                cx.emit(RequestChanged);
                cx.notify();
            }),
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
            body: self.body.read(cx).body(cx),
            auth: self.auth.read(cx).auth(cx),
        }
    }

    pub fn send(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.response, ResponseState::Loading) {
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
        if matches!(self.response, ResponseState::Loading) {
            return;
        }
        let mut req = self.to_request(cx);
        req.headers = caffeine_core::merge_headers(req.parent, folders, &req.headers);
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

        let rx = runtime::spawn(async move {
            let client = Client::new(&Settings::default())?;
            client.send(&resolved).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result: Result<Response, HttpError> = rx
                .await
                .unwrap_or_else(|_| Err(HttpError::Other("envio cancelado".into())));
            let _ = this.update_in(cx, |this, window, cx| match result {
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
            });
        })
        .detach();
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
        let color = theme::method_color(self.method(cx));
        let loading = matches!(self.response, ResponseState::Loading);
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
                    .child(
                        // O Select ocupa toda a altura do pai; uma caixa de 32 px o centraliza.
                        div().w_full().h(px(32.)).child(
                            Select::new(&self.method)
                                .id("method")
                                .appearance(false)
                                .menu_width(px(140.))
                                .w_full()
                                .h(px(32.)),
                        ),
                    ),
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
                    .w(px(104.))
                    .flex_shrink_0()
                    .h_flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::brand())
                    .text_color(black())
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .when(!loading, |d| d.hover(|s| s.opacity(0.85)))
                    .when(loading, |d| d.opacity(0.6))
                    .child(if loading { "Enviando…" } else { "Enviar" })
                    .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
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
        div()
            .v_flex()
            .size_full()
            .child(self.render_url_bar(cx))
            .child(
                TabBar::new("request-tabs")
                    .selected_index(self.request_tab)
                    .children([
                        Tab::new().label(match body_label {
                            Some(l) => format!("Body · {l}"),
                            None => "Body".to_string(),
                        }),
                        Tab::new().label(count("Params", q + self.path_params.len())),
                        Tab::new().label(count("Headers", h)),
                        Tab::new().label(if own_auth { "Auth ●" } else { "Auth" }),
                    ])
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.request_tab = *ix;
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_h_0().child(content))
    }

    fn render_response(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                let content = if self.response_tab == 0 {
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
                    div()
                        .id("response-headers")
                        .size_full()
                        .overflow_y_scroll()
                        .p_3()
                        .v_flex()
                        .gap_1()
                        .children(res.headers.iter().map(|(k, v)| {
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
                            .selected_index(self.response_tab)
                            .children([
                                Tab::new().label("Corpo"),
                                Tab::new().label(format!("Headers ({})", res.headers.len())),
                            ])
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

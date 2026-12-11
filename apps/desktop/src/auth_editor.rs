//! Editor de autenticação, usado na request e na pasta.

use caffeine_core::{ApiKeyLocation, Auth};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme, IndexPath, Sizable, StyledExt};
use gpui_kit::*;

const KINDS: [&str; 5] = [
    "Herdar da pasta",
    "Sem autenticação",
    "Bearer token",
    "Basic",
    "API key",
];
const LOCATIONS: [&str; 2] = ["Header", "Query"];

/// A autenticação mudou.
pub struct AuthChanged;

type Choice = Entity<SelectState<SearchableVec<&'static str>>>;

pub struct AuthEditor {
    kind: Choice,
    token: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    key: Entity<InputState>,
    value: Entity<InputState>,
    location: Choice,
    _subs: Vec<Subscription>,
}

impl EventEmitter<AuthChanged> for AuthEditor {}

impl AuthEditor {
    pub fn new(auth: &Auth, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (ix, token, user, pass, key, value, loc) = match auth {
            Auth::Inherit => (0, "", "", "", "", "", 0),
            Auth::None => (1, "", "", "", "", "", 0),
            Auth::Bearer { token } => (2, token.as_str(), "", "", "", "", 0),
            Auth::Basic { username, password } => {
                (3, "", username.as_str(), password.as_str(), "", "", 0)
            }
            Auth::ApiKey {
                key,
                value,
                location,
            } => (
                4,
                "",
                "",
                "",
                key.as_str(),
                value.as_str(),
                usize::from(*location == ApiKeyLocation::Query),
            ),
        };
        let select =
            |items: Vec<&'static str>, ix: usize, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    SelectState::new(
                        SearchableVec::new(items),
                        Some(IndexPath::new(ix)),
                        window,
                        cx,
                    )
                })
            };
        let kind = select(KINDS.to_vec(), ix, window, cx);
        let location = select(LOCATIONS.to_vec(), loc, window, cx);
        let input = |placeholder: &'static str,
                     v: &str,
                     masked: bool,
                     window: &mut Window,
                     cx: &mut Context<Self>| {
            let v = v.to_string();
            cx.new(|cx| {
                let mut s = InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(v);
                if masked {
                    s.set_masked(true, window, cx);
                }
                s
            })
        };
        let token = input("token (pode usar {{ variável }})", token, false, window, cx);
        let username = input("usuário", user, false, window, cx);
        let password = input("senha", pass, true, window, cx);
        let key = input("nome, ex.: X-API-Key", key, false, window, cx);
        let value = input("valor", value, false, window, cx);

        let mut subs = Vec::new();
        for s in [&kind, &location] {
            subs.push(
                cx.subscribe_in(s, window, |_, _, _: &SelectEvent<_>, _, cx| {
                    cx.emit(AuthChanged);
                    cx.notify();
                }),
            );
        }
        for i in [&token, &username, &password, &key, &value] {
            subs.push(cx.subscribe_in(i, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.emit(AuthChanged);
                }
            }));
        }
        Self {
            kind,
            token,
            username,
            password,
            key,
            value,
            location,
            _subs: subs,
        }
    }

    fn kind_ix(&self, cx: &App) -> usize {
        self.kind
            .read(cx)
            .selected_index(cx)
            .map(|i| i.row)
            .unwrap_or(0)
    }

    pub fn auth(&self, cx: &App) -> Auth {
        let v = |i: &Entity<InputState>| i.read(cx).value().to_string();
        match self.kind_ix(cx) {
            1 => Auth::None,
            2 => Auth::Bearer {
                token: v(&self.token),
            },
            3 => Auth::Basic {
                username: v(&self.username),
                password: v(&self.password),
            },
            4 => Auth::ApiKey {
                key: v(&self.key),
                value: v(&self.value),
                location: if self.location.read(cx).selected_index(cx).map(|i| i.row) == Some(1) {
                    ApiKeyLocation::Query
                } else {
                    ApiKeyLocation::Header
                },
            },
            _ => Auth::Inherit,
        }
    }

    /// Para o contador da aba: a request/pasta tem auth própria.
    pub fn is_own(&self, cx: &App) -> bool {
        self.kind_ix(cx) != 0
    }
}

impl Render for AuthEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let field = |label: &'static str, input: &Entity<InputState>| {
            div()
                .v_flex()
                .gap_1()
                .child(div().text_xs().text_color(muted).child(label))
                .child(Input::new(input).small())
        };
        let hint = |t: &'static str| div().text_sm().text_color(muted).child(t);
        let body = match self.kind_ix(cx) {
            0 => hint("Usa a autenticação da pasta onde está. Configure clicando na pasta.")
                .into_any_element(),
            1 => hint("Nenhum header de autenticação é enviado.").into_any_element(),
            2 => field("TOKEN", &self.token).into_any_element(),
            3 => div()
                .v_flex()
                .gap_3()
                .child(field("USUÁRIO", &self.username))
                .child(field("SENHA", &self.password))
                .into_any_element(),
            _ => div()
                .v_flex()
                .gap_3()
                .child(field("NOME", &self.key))
                .child(field("VALOR", &self.value))
                .child(
                    div()
                        .v_flex()
                        .gap_1()
                        .child(div().text_xs().text_color(muted).child("ENVIAR EM"))
                        .child(div().w(px(160.)).child(Select::new(&self.location).small())),
                )
                .into_any_element(),
        };
        div()
            .v_flex()
            .p_3()
            .gap_3()
            .child(div().w(px(220.)).child(Select::new(&self.kind).small()))
            .child(body)
    }
}

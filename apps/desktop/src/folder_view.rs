//! Configurações de uma pasta: variáveis, headers e autenticação que valem
//! para tudo o que está dentro dela.

use caffeine_core::{Auth, Folder, KeyValue, Variable};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, IconName, Sizable, StyledExt};
use gpui_kit::*;

use crate::kv_editor::{KvChanged, KvEditor};

/// Algo na pasta mudou; o workspace salva.
pub struct FolderChanged;

pub struct FolderView {
    folder: Folder,
    variables: Entity<KvEditor>,
    headers: Entity<KvEditor>,
    bearer: Entity<InputState>,
    tab: usize,
    _subs: Vec<Subscription>,
}

impl EventEmitter<FolderChanged> for FolderView {}

impl FolderView {
    pub fn new(folder: &Folder, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let vars: Vec<KeyValue> = folder
            .variables
            .iter()
            .map(|v| KeyValue {
                key: v.key.clone(),
                value: v.value.clone(),
                enabled: v.enabled,
            })
            .collect();
        let variables = cx.new(|cx| KvEditor::new(&vars, "variável", "valor", window, cx));
        let headers = cx.new(|cx| KvEditor::new(&folder.headers, "Header", "valor", window, cx));
        let token = match &folder.auth {
            Auth::Bearer { token } => token.clone(),
            _ => String::new(),
        };
        let bearer = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("token (vazio: herda da pasta de cima)")
                .default_value(token)
        });
        let subs = vec![
            cx.subscribe(&variables, |_, _, _: &KvChanged, cx| cx.emit(FolderChanged)),
            cx.subscribe(&headers, |_, _, _: &KvChanged, cx| cx.emit(FolderChanged)),
            cx.subscribe_in(&bearer, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.emit(FolderChanged);
                }
            }),
        ];
        Self {
            folder: folder.clone(),
            variables,
            headers,
            bearer,
            tab: 0,
            _subs: subs,
        }
    }

    pub fn id(&self) -> caffeine_core::Id {
        self.folder.id
    }

    /// Nome, pai e ordem vêm do workspace (renomear e mover acontecem lá).
    pub fn sync_meta(&mut self, folder: &Folder, cx: &mut Context<Self>) {
        self.folder.name = folder.name.clone();
        self.folder.parent = folder.parent;
        self.folder.order = folder.order.clone();
        cx.notify();
    }

    /// Lê a tela e devolve a pasta como deve ser salva.
    pub fn to_folder(&self, cx: &App) -> Folder {
        let mut f = self.folder.clone();
        f.variables = self
            .variables
            .read(cx)
            .items(cx)
            .into_iter()
            .map(|kv| Variable {
                key: kv.key,
                value: kv.value,
                secret: false,
                enabled: kv.enabled,
            })
            .collect();
        f.headers = self.headers.read(cx).items(cx);
        let token = self.bearer.read(cx).value().trim().to_string();
        f.auth = if token.is_empty() {
            Auth::Inherit
        } else {
            Auth::Bearer { token }
        };
        f
    }
}

impl Render for FolderView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border, bar_bg) = (t.muted_foreground, t.border, t.secondary);
        let nv = self.variables.read(cx).active_count(cx);
        let nh = self.headers.read(cx).active_count(cx);
        let has_auth = !self.bearer.read(cx).value().trim().is_empty();
        let count = |label: &str, n: usize| {
            if n == 0 {
                label.to_string()
            } else {
                format!("{label} ({n})")
            }
        };
        let (hint, body): (&str, AnyElement) = match self.tab {
            0 => (
                "Valem para tudo dentro desta pasta e vencem as do ambiente. Use {{ nome }}.",
                self.variables.clone().into_any_element(),
            ),
            1 => (
                "Enviados em todas as requests desta pasta. Um header com o mesmo nome na request vence.",
                self.headers.clone().into_any_element(),
            ),
            _ => (
                "Requests com auth \"herdar\" usam este token. Vazio: herda da pasta de cima.",
                div()
                    .v_flex()
                    .p_3()
                    .gap_2()
                    .child(div().text_sm().text_color(muted).child("Bearer token"))
                    .child(Input::new(&self.bearer))
                    .into_any_element(),
            ),
        };
        div()
            .v_flex()
            .size_full()
            .child(
                div()
                    .h_flex()
                    .h(px(48.))
                    .flex_shrink_0()
                    .px_4()
                    .gap_3()
                    .items_center()
                    .bg(bar_bg)
                    .border_b_1()
                    .border_color(border)
                    .child(
                        gpui_kit::component::Icon::new(IconName::FolderOpen)
                            .small()
                            .text_color(crate::theme::brand()),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.folder.name.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child("Configurações da pasta"),
                    ),
            )
            .child(
                TabBar::new("folder-tabs")
                    .selected_index(self.tab)
                    .children([
                        Tab::new().label(count("Variáveis", nv)),
                        Tab::new().label(count("Headers", nh)),
                        Tab::new().label(if has_auth { "Auth (1)" } else { "Auth" }),
                    ])
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.tab = *ix;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .px_4()
                    .pt_3()
                    .pb_1()
                    .text_sm()
                    .text_color(muted)
                    .child(hint),
            )
            .child(
                div()
                    .id("folder-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .child(body),
            )
    }
}

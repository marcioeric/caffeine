//! Configurações de uma pasta: variáveis, headers e autenticação que valem
//! para tudo o que está dentro dela.

use caffeine_core::{Folder, KeyValue, Variable};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, IconName, Sizable, StyledExt};
use gpui_kit::*;

use crate::auth_editor::{AuthChanged, AuthEditor};
use crate::kv_editor::{KvChanged, KvEditor};

/// Algo na pasta mudou; o workspace salva.
pub struct FolderChanged;

pub struct FolderView {
    folder: Folder,
    variables: Entity<KvEditor>,
    headers: Entity<KvEditor>,
    auth: Entity<AuthEditor>,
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
        let auth = cx.new(|cx| AuthEditor::new(&folder.auth, window, cx));
        let subs = vec![
            cx.subscribe(&variables, |_, _, _: &KvChanged, cx| cx.emit(FolderChanged)),
            cx.subscribe(&headers, |_, _, _: &KvChanged, cx| cx.emit(FolderChanged)),
            cx.subscribe(&auth, |_, _, _: &AuthChanged, cx| {
                cx.emit(FolderChanged);
                cx.notify();
            }),
        ];
        Self {
            folder: folder.clone(),
            variables,
            headers,
            auth,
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
        f.auth = self.auth.read(cx).auth(cx);
        f
    }
}

impl Render for FolderView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border, bar_bg) = (t.muted_foreground, t.border, t.secondary);
        let nv = self.variables.read(cx).active_count(cx);
        let nh = self.headers.read(cx).active_count(cx);
        let has_auth = self.auth.read(cx).is_own(cx);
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
                "Requests com auth \"Herdar da pasta\" usam esta. \"Herdar\" aqui sobe para a pasta de cima.",
                self.auth.clone().into_any_element(),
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
                        Tab::new().label(if has_auth { "Auth ●" } else { "Auth" }),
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

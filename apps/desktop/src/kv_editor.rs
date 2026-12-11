//! Lista editável de pares chave/valor (headers, query, variáveis).
//! Com [`KvEditor::with_secrets`], cada linha ganha o botão de valor secreto.

use caffeine_core::KeyValue;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, IconName, Sizable, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme;

struct Row {
    key: Entity<InputState>,
    value: Entity<InputState>,
    enabled: bool,
    secret: bool,
}

/// Uma linha com a marca de segredo, para variáveis.
#[derive(Debug, Clone, PartialEq)]
pub struct KvItem {
    pub kv: KeyValue,
    pub secret: bool,
}

/// Emitido a cada mudança (texto, liga/desliga, exclusão).
pub struct KvChanged;

pub struct KvEditor {
    rows: Vec<Row>,
    key_placeholder: SharedString,
    value_placeholder: SharedString,
    secrets: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<KvChanged> for KvEditor {}

impl KvEditor {
    pub fn new(
        items: &[KeyValue],
        key_placeholder: &str,
        value_placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let items: Vec<KvItem> = items
            .iter()
            .map(|kv| KvItem {
                kv: kv.clone(),
                secret: false,
            })
            .collect();
        Self::build(
            &items,
            false,
            key_placeholder,
            value_placeholder,
            window,
            cx,
        )
    }

    /// Editor de variáveis: cada linha pode ser marcada como secreta (valor mascarado).
    pub fn with_secrets(
        items: &[KvItem],
        key_placeholder: &str,
        value_placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(items, true, key_placeholder, value_placeholder, window, cx)
    }

    fn build(
        items: &[KvItem],
        secrets: bool,
        key_placeholder: &str,
        value_placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            rows: Vec::new(),
            key_placeholder: key_placeholder.to_string().into(),
            value_placeholder: value_placeholder.to_string().into(),
            secrets,
            _subs: Vec::new(),
        };
        for it in items {
            this.push_row(
                &it.kv.key,
                &it.kv.value,
                it.kv.enabled,
                it.secret,
                window,
                cx,
            );
        }
        this.ensure_trailing_empty(window, cx);
        this
    }

    fn push_row(
        &mut self,
        key: &str,
        value: &str,
        enabled: bool,
        secret: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kp = self.key_placeholder.clone();
        let vp = self.value_placeholder.clone();
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(kp)
                .default_value(key.to_string())
        });
        let value = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .placeholder(vp)
                .default_value(value.to_string());
            state.set_masked(secret, window, cx);
            state
        });
        // Digitar na última linha cria uma nova linha vazia, como no Insomnia clássico.
        for input in [&key, &value] {
            self._subs.push(cx.subscribe_in(
                input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        this.ensure_trailing_empty(window, cx);
                        cx.emit(KvChanged);
                        cx.notify();
                    }
                },
            ));
        }
        self.rows.push(Row {
            key,
            value,
            enabled,
            secret,
        });
    }

    fn ensure_trailing_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last_empty = self.rows.last().is_some_and(|r| {
            r.key.read(cx).value().is_empty() && r.value.read(cx).value().is_empty()
        });
        if !last_empty {
            self.push_row("", "", true, false, window, cx);
        }
    }

    /// Pares preenchidos, na ordem da tela.
    pub fn items(&self, cx: &App) -> Vec<KeyValue> {
        self.items_with_secrets(cx)
            .into_iter()
            .map(|i| i.kv)
            .collect()
    }

    /// Como [`KvEditor::items`], com a marca de segredo de cada linha.
    pub fn items_with_secrets(&self, cx: &App) -> Vec<KvItem> {
        self.rows
            .iter()
            .map(|r| KvItem {
                kv: KeyValue {
                    key: r.key.read(cx).value().to_string(),
                    value: r.value.read(cx).value().to_string(),
                    enabled: r.enabled,
                },
                secret: r.secret,
            })
            .filter(|i| !i.kv.key.is_empty() || !i.kv.value.is_empty())
            .collect()
    }

    pub fn active_count(&self, cx: &App) -> usize {
        self.items(cx)
            .iter()
            .filter(|kv| kv.enabled && !kv.key.is_empty())
            .count()
    }
}

impl Render for KvEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let last = self.rows.len().saturating_sub(1);
        let t = cx.theme();
        let (muted, border, hover) = (t.muted_foreground, t.border, t.list_hover);
        let secrets = self.secrets;
        // Tabela plana: linhas finas, campos sem caixa, ações só onde fazem sentido.
        div()
            .v_flex()
            .px_2()
            .py_1()
            .children(self.rows.iter().enumerate().map(|(ix, row)| {
                let placeholder = ix == last;
                let secret = row.secret;
                let enabled = row.enabled || placeholder;
                let cell = |input: &Entity<InputState>| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .child(Input::new(input).small().appearance(false))
                };
                div()
                    .id(("kv-row", ix))
                    .group("kv-row")
                    .h_flex()
                    .h(px(34.))
                    .items_center()
                    .gap_1()
                    .border_b_1()
                    .border_color(border.opacity(0.6))
                    .rounded_sm()
                    .hover(|s| s.bg(hover.opacity(0.5)))
                    .when(!enabled, |d| d.opacity(0.45))
                    .child(
                        div()
                            .w(px(24.))
                            .flex()
                            .justify_center()
                            .when(!placeholder, |d| {
                                d.child(
                                    Checkbox::new(("kv-on", ix)).checked(row.enabled).on_change(
                                        cx.listener(move |this, checked: &bool, _, cx| {
                                            if let Some(r) = this.rows.get_mut(ix) {
                                                r.enabled = *checked;
                                            }
                                            cx.emit(KvChanged);
                                            cx.notify();
                                        }),
                                    ),
                                )
                            }),
                    )
                    .child(cell(&row.key))
                    .child(div().w(px(1.)).h(px(18.)).bg(border))
                    .child(cell(&row.value))
                    .when(secrets, |d| {
                        d.child(div().w(px(26.)).when(!placeholder, |d| {
                            d.child(
                                Button::new(("kv-secret", ix))
                                    .ghost()
                                    .xsmall()
                                    .icon(if secret {
                                        IconName::EyeOff
                                    } else {
                                        IconName::Eye
                                    })
                                    .text_color(if secret { theme::brand() } else { muted })
                                    .tooltip(if secret {
                                        "Secreta: fica no cofre do sistema e não sincroniza"
                                    } else {
                                        "Marcar como secreta"
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(r) = this.rows.get_mut(ix) {
                                            r.secret = !r.secret;
                                            let on = r.secret;
                                            r.value
                                                .update(cx, |s, cx| s.set_masked(on, window, cx));
                                        }
                                        cx.emit(KvChanged);
                                        cx.notify();
                                    })),
                            )
                        }))
                    })
                    .child(div().w(px(26.)).when(!placeholder, |d| {
                        d.child(
                            Button::new(("kv-del", ix))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .text_color(muted)
                                .tooltip("Remover")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if ix < this.rows.len() {
                                        this.rows.remove(ix);
                                    }
                                    this.ensure_trailing_empty(window, cx);
                                    cx.emit(KvChanged);
                                    cx.notify();
                                })),
                        )
                    }))
            }))
    }
}

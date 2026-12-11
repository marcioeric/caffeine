//! Lista editável de pares chave/valor (headers, query).

use caffeine_core::KeyValue;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, StyledExt};
use gpui_kit::*;

struct Row {
    key: Entity<InputState>,
    value: Entity<InputState>,
    enabled: bool,
}

/// Emitido a cada mudança (texto, liga/desliga, exclusão).
pub struct KvChanged;

pub struct KvEditor {
    rows: Vec<Row>,
    key_placeholder: SharedString,
    value_placeholder: SharedString,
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
        let mut this = Self {
            rows: Vec::new(),
            key_placeholder: key_placeholder.to_string().into(),
            value_placeholder: value_placeholder.to_string().into(),
            _subs: Vec::new(),
        };
        for kv in items {
            this.push_row(&kv.key, &kv.value, kv.enabled, window, cx);
        }
        this.ensure_trailing_empty(window, cx);
        this
    }

    fn push_row(
        &mut self,
        key: &str,
        value: &str,
        enabled: bool,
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
            InputState::new(window, cx)
                .placeholder(vp)
                .default_value(value.to_string())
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
        });
    }

    fn ensure_trailing_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last_empty = self.rows.last().is_some_and(|r| {
            r.key.read(cx).value().is_empty() && r.value.read(cx).value().is_empty()
        });
        if !last_empty {
            self.push_row("", "", true, window, cx);
        }
    }

    /// Pares preenchidos, na ordem da tela.
    pub fn items(&self, cx: &App) -> Vec<KeyValue> {
        self.rows
            .iter()
            .map(|r| KeyValue {
                key: r.key.read(cx).value().to_string(),
                value: r.value.read(cx).value().to_string(),
                enabled: r.enabled,
            })
            .filter(|kv| !kv.key.is_empty() || !kv.value.is_empty())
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
        let muted = cx.theme().muted_foreground;
        div()
            .v_flex()
            .gap_1()
            .p_2()
            .children(self.rows.iter().enumerate().map(|(ix, row)| {
                let is_placeholder_row = ix == last;
                div()
                    .id(("kv-row", ix))
                    .h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Checkbox::new(("kv-on", ix))
                            .checked(row.enabled)
                            .disabled(is_placeholder_row)
                            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(r) = this.rows.get_mut(ix) {
                                    r.enabled = *checked;
                                }
                                cx.emit(KvChanged);
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().child(Input::new(&row.key).small()))
                    .child(div().flex_1().child(Input::new(&row.value).small()))
                    .child(
                        Button::new(("kv-del", ix))
                            .ghost()
                            .xsmall()
                            .label("✕")
                            .text_color(muted)
                            .disabled(is_placeholder_row)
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
    }
}

//! Editor de ambientes: lista à esquerda, nome e variáveis à direita.
//! O ambiente base vale sempre; os outros sobrescrevem as variáveis dele.

use caffeine_core::{Environment, KeyValue, Variable};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Sizable, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::kv_editor::{KvChanged, KvEditor, KvItem};

/// A lista de ambientes mudou (nome, variáveis, novo ou excluído).
pub struct EnvironmentsChanged;

struct EnvRow {
    env: Environment,
    name: Entity<InputState>,
    vars: Entity<KvEditor>,
}

pub struct EnvEditor {
    rows: Vec<EnvRow>,
    selected: usize,
    /// Onde ficam os valores secretos, para o rodapé.
    secret_note: SharedString,
    _subs: Vec<Subscription>,
}

impl EventEmitter<EnvironmentsChanged> for EnvEditor {}

impl EnvEditor {
    pub fn new(
        envs: &[Environment],
        secret_note: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            rows: Vec::new(),
            selected: 0,
            secret_note: secret_note.into(),
            _subs: Vec::new(),
        };
        for env in envs {
            this.push(env.clone(), window, cx);
        }
        this
    }

    fn push(&mut self, env: Environment, window: &mut Window, cx: &mut Context<Self>) {
        let items: Vec<KvItem> = env
            .variables
            .iter()
            .map(|v| KvItem {
                kv: KeyValue {
                    key: v.key.clone(),
                    value: v.value.clone(),
                    enabled: v.enabled,
                },
                secret: v.secret,
            })
            .collect();
        let vars = cx.new(|cx| KvEditor::with_secrets(&items, "variável", "valor", window, cx));
        let label = env.name.clone();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(label));
        self._subs
            .push(cx.subscribe(&vars, |_, _, _: &KvChanged, cx| {
                cx.emit(EnvironmentsChanged);
            }));
        self._subs.push(
            cx.subscribe_in(&name, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.emit(EnvironmentsChanged);
                    cx.notify();
                }
            }),
        );
        self.rows.push(EnvRow { env, name, vars });
    }

    /// Estado atual de todos os ambientes, como devem ser salvos.
    pub fn environments(&self, cx: &App) -> Vec<Environment> {
        self.rows
            .iter()
            .map(|row| {
                let mut env = row.env.clone();
                let name = row.name.read(cx).value().trim().to_string();
                if !name.is_empty() {
                    env.name = name;
                }
                env.variables = row
                    .vars
                    .read(cx)
                    .items_with_secrets(cx)
                    .into_iter()
                    .map(|it| Variable {
                        secret: it.secret,
                        key: it.kv.key,
                        value: it.kv.value,
                        enabled: it.kv.enabled,
                    })
                    .collect();
                env
            })
            .collect()
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let env = Environment {
            id: ulid::Ulid::new(),
            name: format!("Ambiente {}", self.rows.len()),
            is_base: false,
            color: None,
            variables: vec![],
        };
        self.push(env, window, cx);
        self.selected = self.rows.len() - 1;
        cx.emit(EnvironmentsChanged);
        cx.notify();
    }

    fn remove_selected(&mut self, cx: &mut Context<Self>) {
        if self.rows.get(self.selected).is_some_and(|r| !r.env.is_base) {
            self.rows.remove(self.selected);
            self.selected = self.selected.saturating_sub(1);
            cx.emit(EnvironmentsChanged);
            cx.notify();
        }
    }
}

/// Cor do marcador de cada ambiente na lista.
fn env_color(ix: usize, is_base: bool) -> Hsla {
    if is_base {
        return crate::theme::brand();
    }
    const PALETTE: [u32; 6] = [0x6cb6ff, 0x57d9a3, 0xc792ea, 0xf5a623, 0xff6b6b, 0x4dd0e1];
    gpui_kit::rgb(PALETTE[(ix + PALETTE.len() - 1) % PALETTE.len()]).into()
}

impl Render for EnvEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (border, side_bg, active_bg, hover_bg, muted, fg) = (
            t.border,
            t.sidebar,
            t.sidebar_accent,
            t.list_hover,
            t.muted_foreground,
            t.foreground,
        );
        let list = self.rows.iter().enumerate().map(|(ix, row)| {
            let label = row.name.read(cx).value().to_string();
            let selected = ix == self.selected;
            let count = row.vars.read(cx).active_count(cx);
            div()
                .id(("env", ix))
                .h_flex()
                .h(px(34.))
                .px_3()
                .gap_2()
                .items_center()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .when(selected, |d| d.bg(active_bg))
                .when(!selected, |d| d.hover(|s| s.bg(hover_bg)))
                .child(
                    div()
                        .size(px(8.))
                        .rounded_full()
                        .bg(env_color(ix, row.env.is_base)),
                )
                .child(div().flex_1().truncate().text_color(fg).child(label))
                .child(div().text_xs().text_color(muted).child(count.to_string()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = ix;
                    cx.notify();
                }))
        });
        let current = self.rows.get(self.selected);
        let selected_ix = self.selected;
        let caps = |label: &'static str| {
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(muted)
                .child(label)
        };

        div()
            .h_flex()
            .h(px(480.))
            .w_full()
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(border)
            .child(
                div()
                    .v_flex()
                    .w(px(220.))
                    .h_full()
                    .p_2()
                    .gap_0p5()
                    .bg(side_bg)
                    .border_r_1()
                    .border_color(border)
                    .child(div().px_3().pt_1().pb_2().child(caps("AMBIENTES")))
                    .children(list)
                    .child(div().flex_1())
                    .child(
                        Button::new("env-add")
                            .ghost()
                            .small()
                            .w_full()
                            .label("+ Novo ambiente")
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            )
            .child(
                div()
                    .id("env-detail")
                    .flex_1()
                    .h_full()
                    .overflow_y_scroll()
                    .v_flex()
                    .when_some(current, |d, row| {
                        let is_base = row.env.is_base;
                        d.child(
                            div()
                                .h_flex()
                                .gap_3()
                                .px_4()
                                .pt_4()
                                .items_center()
                                .child(div().size(px(12.)).rounded_full().bg(env_color(selected_ix, is_base)))
                                .child(if is_base {
                                    div()
                                        .flex_1()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(row.name.read(cx).value().to_string())
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex_1()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(Input::new(&row.name).appearance(false))
                                        .into_any_element()
                                })
                                .when(!is_base, |d| {
                                    d.child(
                                        Button::new("env-del")
                                            .ghost()
                                            .small()
                                            .label("Excluir")
                                            .text_color(crate::theme::error())
                                            .on_click(cx.listener(|this, _, _, cx| this.remove_selected(cx))),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .px_4()
                                .pt_1()
                                .pb_3()
                                .text_sm()
                                .text_color(muted)
                                .child(if is_base {
                                    "Valem em todos os ambientes. Use {{ nome }} na URL, nos headers ou no body."
                                } else {
                                    "Quando este ambiente está ativo, estas variáveis substituem as do Base."
                                }),
                        )
                        .child(
                            div()
                                .h_flex()
                                .px_4()
                                .gap_2()
                                .pb_1()
                                .border_b_1()
                                .border_color(border)
                                .child(div().w(px(16.)))
                                .child(div().flex_1().child(caps("VARIÁVEL")))
                                .child(div().flex_1().child(caps("VALOR")))
                                .child(div().w(px(52.))),
                        )
                        .child(div().px_2().pt_1().child(row.vars.clone()))
                        .child(div().flex_1())
                        .child(
                            div()
                                .h_flex()
                                .gap_2()
                                .px_4()
                                .py_3()
                                .items_center()
                                .text_xs()
                                .text_color(muted)
                                .child(
                                    gpui_kit::component::Icon::new(gpui_kit::component::IconName::EyeOff)
                                        .xsmall()
                                        .text_color(muted),
                                )
                                .child(self.secret_note.clone()),
                        )
                    }),
            )
    }
}

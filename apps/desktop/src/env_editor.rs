//! Editor de ambientes: lista à esquerda, nome e variáveis à direita.
//! O ambiente base vale sempre; os outros sobrescrevem as variáveis dele.

use caffeine_core::{Environment, KeyValue, Variable};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::kv_editor::{KvChanged, KvEditor};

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
    _subs: Vec<Subscription>,
}

impl EventEmitter<EnvironmentsChanged> for EnvEditor {}

impl EnvEditor {
    pub fn new(envs: &[Environment], window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            rows: Vec::new(),
            selected: 0,
            _subs: Vec::new(),
        };
        for env in envs {
            this.push(env.clone(), window, cx);
        }
        this
    }

    fn push(&mut self, env: Environment, window: &mut Window, cx: &mut Context<Self>) {
        let items: Vec<KeyValue> = env
            .variables
            .iter()
            .map(|v| KeyValue {
                key: v.key.clone(),
                value: v.value.clone(),
                enabled: v.enabled,
            })
            .collect();
        let vars = cx.new(|cx| KvEditor::new(&items, "variável", "valor", window, cx));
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
                    .items(cx)
                    .into_iter()
                    .map(|kv| Variable {
                        secret: row
                            .env
                            .variables
                            .iter()
                            .any(|v| v.key == kv.key && v.secret),
                        key: kv.key,
                        value: kv.value,
                        enabled: kv.enabled,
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

impl Render for EnvEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (border, active_bg, hover_bg, muted) =
            (t.border, t.list_active, t.list_hover, t.muted_foreground);
        let list = self.rows.iter().enumerate().map(|(ix, row)| {
            let label = row.name.read(cx).value().to_string();
            let selected = ix == self.selected;
            div()
                .id(("env", ix))
                .px_3()
                .py_1p5()
                .text_sm()
                .cursor_pointer()
                .when(selected, |d| d.bg(active_bg))
                .when(!selected, |d| d.hover(|s| s.bg(hover_bg)))
                .child(if row.env.is_base {
                    format!("{label} (base)")
                } else {
                    label
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = ix;
                    cx.notify();
                }))
        });
        let current = self.rows.get(self.selected);
        let is_base = current.is_some_and(|r| r.env.is_base);

        div()
            .h_flex()
            .h(px(420.))
            .w_full()
            .items_start()
            .child(
                div()
                    .v_flex()
                    .w(px(180.))
                    .h_full()
                    .border_r_1()
                    .border_color(border)
                    .children(list)
                    .child(div().flex_1())
                    .child(
                        div().p_2().child(
                            Button::new("env-add")
                                .small()
                                .w_full()
                                .label("+ Novo ambiente")
                                .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                        ),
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
                        d.child(
                            div()
                                .h_flex()
                                .gap_2()
                                .p_2()
                                .child(div().flex_1().child(Input::new(&row.name).small().disabled(is_base)))
                                .child(
                                    Button::new("env-del")
                                        .small()
                                        .danger()
                                        .label("Excluir")
                                        .disabled(is_base)
                                        .on_click(cx.listener(|this, _, _, cx| this.remove_selected(cx))),
                                ),
                        )
                        .child(
                            div()
                                .px_3()
                                .text_xs()
                                .text_color(muted)
                                .child(if is_base {
                                    "Valem em todos os ambientes. Use com {{ nome }} na URL, headers ou body."
                                } else {
                                    "Sobrescrevem as variáveis do ambiente base quando este ambiente está ativo."
                                }),
                        )
                        .child(row.vars.clone())
                    }),
            )
    }
}

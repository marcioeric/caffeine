//! Corpo da request: JSON, texto, formulário, multipart ou arquivo.

use caffeine_core::{Body, KeyValue, MultipartField, MultipartValue};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme, IndexPath, Sizable, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::kv_editor::{KvChanged, KvEditor};

const KINDS: [&str; 7] = [
    "Sem corpo",
    "JSON",
    "Texto",
    "Formulário",
    "Multipart",
    "Arquivo",
    "GraphQL",
];

/// O corpo mudou.
pub struct BodyChanged;

pub struct BodyEditor {
    kind: Entity<SelectState<SearchableVec<&'static str>>>,
    text: Entity<EditorState>,
    content_type: Entity<InputState>,
    form: Entity<KvEditor>,
    multipart: Entity<KvEditor>,
    file: Entity<InputState>,
    gql_query: Entity<EditorState>,
    gql_vars: Entity<EditorState>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<BodyChanged> for BodyEditor {}

impl BodyEditor {
    pub fn new(body: &Body, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (ix, text, ct, form, parts, file) = match body {
            Body::None => (
                1,
                String::new(),
                String::new(),
                vec![],
                vec![],
                String::new(),
            ),
            Body::Json { text } => (
                1,
                text.clone(),
                String::new(),
                vec![],
                vec![],
                String::new(),
            ),
            Body::Raw { text, content_type } => (
                2,
                text.clone(),
                content_type.clone(),
                vec![],
                vec![],
                String::new(),
            ),
            Body::Form { fields } => (
                3,
                String::new(),
                String::new(),
                fields.clone(),
                vec![],
                String::new(),
            ),
            Body::Multipart { fields } => (
                4,
                String::new(),
                String::new(),
                vec![],
                fields
                    .iter()
                    .map(|f| KeyValue {
                        key: f.name.clone(),
                        value: match &f.value {
                            MultipartValue::Text { value } => value.clone(),
                            MultipartValue::File { path } => format!("@{path}"),
                        },
                        enabled: true,
                    })
                    .collect(),
                String::new(),
            ),
            Body::Graphql { .. } => (
                6,
                String::new(),
                String::new(),
                vec![],
                vec![],
                String::new(),
            ),
            Body::File { path } => (
                5,
                String::new(),
                String::new(),
                vec![],
                vec![],
                path.clone(),
            ),
        };
        // Sem corpo começa no JSON: é o que quase todo mundo digita.
        let lang = if ix == 2 { "text" } else { "json" };
        let kind = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(KINDS.to_vec()),
                Some(IndexPath::new(ix)),
                window,
                cx,
            )
        });
        let text = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .line_number(true)
                .placeholder("Corpo da request")
                .default_value(text)
        });
        let (gq, gv) = match body {
            Body::Graphql { query, variables } => (query.clone(), variables.clone()),
            _ => (String::new(), String::new()),
        };
        let gql_query = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("text")
                .line_number(true)
                .placeholder("query { … }")
                .default_value(gq)
        });
        let gql_vars = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .line_number(true)
                .placeholder("{ \"id\": 1 }")
                .default_value(gv)
        });
        let ct = if ct.is_empty() {
            "text/plain".to_string()
        } else {
            ct
        };
        let content_type = cx.new(|cx| InputState::new(window, cx).default_value(ct));
        let form = cx.new(|cx| KvEditor::new(&form, "campo", "valor", window, cx));
        let multipart = cx
            .new(|cx| KvEditor::new(&parts, "campo", "valor ou @/caminho/do/arquivo", window, cx));
        let file = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("/caminho/do/arquivo")
                .default_value(file)
        });

        let mut subs =
            vec![
                cx.subscribe_in(&kind, window, |this, _, _: &SelectEvent<_>, _, cx| {
                    let lang = if this.kind_ix(cx) == 2 {
                        "text"
                    } else {
                        "json"
                    };
                    this.text.update(cx, |s, cx| s.set_highlighter(lang, cx));
                    cx.emit(BodyChanged);
                    cx.notify();
                }),
            ];
        for e in [&text, &gql_query, &gql_vars] {
            subs.push(cx.subscribe_in(e, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.emit(BodyChanged);
                }
            }));
        }
        for i in [&content_type, &file] {
            subs.push(cx.subscribe_in(i, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.emit(BodyChanged);
                }
            }));
        }
        for k in [&form, &multipart] {
            subs.push(cx.subscribe(k, |_, _, _: &KvChanged, cx| cx.emit(BodyChanged)));
        }
        Self {
            kind,
            text,
            content_type,
            form,
            multipart,
            file,
            gql_query,
            gql_vars,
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

    /// Rótulo curto para a aba ("JSON", "Formulário"…), ou `None` sem corpo.
    pub fn label(&self, cx: &App) -> Option<&'static str> {
        match self.body(cx) {
            Body::None => None,
            _ => Some(KINDS[self.kind_ix(cx).min(KINDS.len() - 1)]),
        }
    }

    pub fn body(&self, cx: &App) -> Body {
        let text = || self.text.read(cx).value().to_string();
        match self.kind_ix(cx) {
            1 => {
                let t = text();
                if t.trim().is_empty() {
                    Body::None
                } else {
                    Body::Json { text: t }
                }
            }
            2 => {
                let t = text();
                if t.is_empty() {
                    Body::None
                } else {
                    Body::Raw {
                        text: t,
                        content_type: self.content_type.read(cx).value().trim().to_string(),
                    }
                }
            }
            3 => Body::Form {
                fields: self.form.read(cx).items(cx),
            },
            4 => Body::Multipart {
                fields: self
                    .multipart
                    .read(cx)
                    .items(cx)
                    .into_iter()
                    .filter(|kv| kv.enabled)
                    .map(|kv| MultipartField {
                        value: match kv.value.strip_prefix('@') {
                            Some(path) => MultipartValue::File {
                                path: path.to_string(),
                            },
                            None => MultipartValue::Text { value: kv.value },
                        },
                        name: kv.key,
                    })
                    .collect(),
            },
            5 => Body::File {
                path: self.file.read(cx).value().trim().to_string(),
            },
            6 => {
                let query = self.gql_query.read(cx).value().to_string();
                if query.trim().is_empty() {
                    Body::None
                } else {
                    Body::Graphql {
                        query,
                        variables: self.gql_vars.read(cx).value().to_string(),
                    }
                }
            }
            _ => Body::None,
        }
    }
}

impl Render for BodyEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border) = (t.muted_foreground, t.border);
        let ix = self.kind_ix(cx);
        let content = match ix {
            1 | 2 => Editor::new(&self.text)
                .h_full()
                .bordered(false)
                .into_any_element(),
            3 => self.form.clone().into_any_element(),
            4 => div()
                .v_flex()
                .child(self.multipart.clone())
                .child(
                    div()
                        .px_3()
                        .text_xs()
                        .text_color(muted)
                        .child("Para enviar um arquivo, comece o valor com @, como no curl."),
                )
                .into_any_element(),
            5 => div()
                .v_flex()
                .p_3()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("ARQUIVO ENVIADO COMO CORPO"),
                )
                .child(Input::new(&self.file).small())
                .into_any_element(),
            6 => div()
                .v_flex()
                .size_full()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(Editor::new(&self.gql_query).h_full().bordered(false)),
                )
                .child(
                    div()
                        .h_flex()
                        .h(px(28.))
                        .px_3()
                        .items_center()
                        .border_t_1()
                        .border_color(border)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child("VARIABLES (JSON)"),
                )
                .child(
                    div()
                        .h(px(160.))
                        .flex_shrink_0()
                        .child(Editor::new(&self.gql_vars).h_full().bordered(false)),
                )
                .into_any_element(),
            _ => div()
                .p_3()
                .text_sm()
                .text_color(muted)
                .child("Esta request não envia corpo.")
                .into_any_element(),
        };
        div()
            .v_flex()
            .size_full()
            .child(
                div()
                    .h_flex()
                    .h(px(40.))
                    .flex_shrink_0()
                    .px_2()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(div().w(px(150.)).child(Select::new(&self.kind).small()))
                    .when(ix == 2, |d| {
                        d.child(div().text_xs().text_color(muted).child("Content-Type"))
                            .child(
                                div()
                                    .w(px(220.))
                                    .child(Input::new(&self.content_type).small()),
                            )
                    }),
            )
            .child(div().flex_1().min_h_0().overflow_hidden().child(content))
    }
}

//! Conteúdo da modal "Importar": colar texto ou escolher um arquivo.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::{ActiveTheme, Sizable, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme;

/// Pediram para importar este texto.
pub struct ImportRequested(pub String);

pub struct ImportPanel {
    text: Entity<EditorState>,
    error: Option<String>,
}

impl EventEmitter<ImportRequested> for ImportPanel {}

impl ImportPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("text")
                .line_number(false)
                .soft_wrap(true)
                .placeholder("curl https://api.exemplo.com/…  ou o conteúdo de um export")
        });
        Self { text, error: None }
    }

    pub fn text_handle(&self) -> Entity<EditorState> {
        self.text.clone()
    }

    pub fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.error = error;
        cx.notify();
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Importar".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |this, _, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        match std::fs::read_to_string(path) {
                            Ok(text) => cx.emit(ImportRequested(text)),
                            Err(e) => this.set_error(
                                Some(format!("Não consegui ler {}: {e}", path.display())),
                                cx,
                            ),
                        }
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => {
                    eprintln!("seletor de arquivos: {e}");
                    this.set_error(
                        Some(
                            "O seletor de arquivos do sistema não abriu. Cole o conteúdo acima."
                                .into(),
                        ),
                        cx,
                    )
                }
                Err(_) => {}
            });
        })
        .detach();
    }
}

impl Render for ImportPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border) = (t.muted_foreground, t.border);
        let chip = |label: &'static str| {
            div()
                .px_2()
                .py_0p5()
                .rounded_md()
                .bg(t.secondary)
                .text_xs()
                .child(label)
        };
        div()
            .v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("Cole um comando cURL ou o conteúdo de um export, ou escolha o arquivo. O formato é reconhecido sozinho."),
            )
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(chip("Insomnia v4 (JSON)"))
                    .child(chip("Insomnia v5 (YAML)"))
                    .child(chip("Postman v2.0 / v2.1"))
                    .child(chip("cURL")),
            )
            .child(
                div()
                    .h(px(260.))
                    .rounded_lg()
                    .overflow_hidden()
                    .border_1()
                    .border_color(border)
                    .child(Editor::new(&self.text).h_full().bordered(false)),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_sm().text_color(theme::error()).child(e))
            })
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(
                        Button::new("import-file")
                            .ghost()
                            .small()
                            .label("Escolher arquivo…")
                            .on_click(cx.listener(|this, _, window, cx| this.choose_file(window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("import-go")
                            .primary()
                            .label("Importar")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let text = this.text.read(cx).value().to_string();
                                if text.trim().is_empty() {
                                    this.set_error(Some("Cole algo ou escolha um arquivo.".into()), cx);
                                } else {
                                    cx.emit(ImportRequested(text));
                                }
                            })),
                    ),
            )
    }
}

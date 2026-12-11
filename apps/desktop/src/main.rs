//! App desktop nativo do Caffeine, feito com GPUI e gpui-kit.

use gpui_kit::component::button::*;
use gpui_kit::component::label::Label;
use gpui_kit::component::*;
use gpui_kit::*;

/// Janela principal. Por enquanto só o esqueleto do layout:
/// barra lateral de coleções e área da request.
struct CaffeineWindow;

impl Render for CaffeineWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .h_flex()
            .size_full()
            .child(
                div()
                    .v_flex()
                    .w(px(260.))
                    .h_full()
                    .p_3()
                    .gap_2()
                    .border_r_1()
                    .child(Label::new("Coleções"))
                    .child(Label::new("Nenhuma coleção ainda")),
            )
            .child(
                div()
                    .v_flex()
                    .flex_1()
                    .h_full()
                    .gap_3()
                    .items_center()
                    .justify_center()
                    .child(Label::new("Caffeine"))
                    .child(
                        Button::new("new-request")
                            .primary()
                            .label("Nova request")
                            .on_click(|_, _, _| tracing_stub()),
                    ),
            )
    }
}

fn tracing_stub() {
    // Criar requests chega no M1.
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| CaffeineWindow)
            })
            .detach_and_log_err(cx);
        });
}

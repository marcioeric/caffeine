//! App desktop nativo do Caffeine, feito com GPUI e gpui-kit.

mod auth_editor;
mod body_editor;
mod env_editor;
mod folder_view;
mod import_panel;
mod kv_editor;
mod message_log;
mod request_view;
mod runtime;
mod theme;
mod workspace;

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;

fn main() {
    runtime::init();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            theme::apply_overrides(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1280.), px(800.)), cx)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Caffeine".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| workspace::Workspace::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}

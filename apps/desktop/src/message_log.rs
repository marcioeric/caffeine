//! Log de mensagens de uma conexão (WebSocket ou stream gRPC): enviadas,
//! recebidas e avisos, com o instante desde a abertura.

use std::time::Duration;

use caffeine_http::human_duration;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, StyledExt};
use gpui_kit::*;

use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Sent,
    Received,
    Info,
    Error,
}

#[derive(Clone)]
pub struct LogEntry {
    pub dir: Dir,
    pub text: String,
    pub at: Duration,
}

impl LogEntry {
    pub fn new(dir: Dir, text: impl Into<String>, at: Duration) -> Self {
        Self {
            dir,
            text: text.into(),
            at,
        }
    }

    /// Quantas entradas são mensagens de verdade (não avisos).
    pub fn count_messages(log: &[LogEntry]) -> usize {
        log.iter()
            .filter(|e| matches!(e.dir, Dir::Sent | Dir::Received))
            .count()
    }
}

/// JSON com objeto ou lista vira texto indentado; o resto fica como veio.
pub fn pretty(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .filter(|v| v.is_object() || v.is_array())
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| text.to_string())
}

pub fn render_log(log: &[LogEntry], empty: &'static str, cx: &App) -> AnyElement {
    let t = cx.theme();
    let (muted, border, fg) = (t.muted_foreground, t.border, t.foreground);
    if log.is_empty() {
        return div()
            .size_full()
            .v_flex()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(muted)
            .child(div().text_lg().text_color(theme::brand()).child("☕"))
            .child(empty)
            .into_any_element();
    }
    div()
        .id("message-log")
        .size_full()
        .overflow_y_scroll()
        .v_flex()
        .children(log.iter().enumerate().map(|(ix, e)| {
            let (icon, color) = match e.dir {
                Dir::Sent => (Some(IconName::ArrowUp), theme::brand()),
                Dir::Received => (Some(IconName::ArrowDown), theme::received()),
                Dir::Info => (None, muted),
                Dir::Error => (None, theme::error()),
            };
            let message = matches!(e.dir, Dir::Sent | Dir::Received);
            div()
                .id(("log", ix))
                .h_flex()
                .items_start()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(border.opacity(0.6))
                .when(e.dir == Dir::Sent, |d| d.bg(theme::brand().opacity(0.06)))
                .child(
                    div()
                        .w(px(64.))
                        .flex_shrink_0()
                        .text_xs()
                        .font_family("monospace")
                        .text_color(muted)
                        .pt_0p5()
                        .child(format!("+{}", human_duration(e.at))),
                )
                .child(
                    div()
                        .w(px(16.))
                        .flex_shrink_0()
                        .pt_0p5()
                        .children(icon.map(|i| Icon::new(i).small().text_color(color))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .when(message, |d| d.font_family("monospace").text_color(fg))
                        .when(!message, |d| d.text_color(color))
                        .child(if message {
                            pretty(&e.text)
                        } else {
                            e.text.clone()
                        }),
                )
        }))
        .into_any_element()
}

use gpui_kit::prelude::FluentBuilder as _;

//! Janela principal: barra lateral com as requests e a request selecionada.

use caffeine_core::{Auth, Body, Method, Request};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::{ActiveTheme, Sizable, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::request_view::{RequestChanged, RequestView, sample_requests};
use crate::theme;

pub struct Workspace {
    requests: Vec<Entity<RequestView>>,
    selected: usize,
    filter: Entity<InputState>,
    _subs: Vec<Subscription>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filtrar"));
        let mut this = Self {
            requests: Vec::new(),
            selected: 0,
            filter,
            _subs: Vec::new(),
        };
        let filter_sub = cx.observe(&this.filter, |_, _, cx| cx.notify());
        this._subs.push(filter_sub);
        for req in sample_requests() {
            this.add_request(&req, window, cx);
        }
        this
    }

    fn add_request(&mut self, req: &Request, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| RequestView::new(req, window, cx));
        self._subs
            .push(cx.subscribe(&view, |_, _, _: &RequestChanged, cx| cx.notify()));
        self.requests.push(view);
    }

    fn new_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let req = Request {
            id: ulid::Ulid::new(),
            parent: None,
            order: String::new(),
            name: format!("Nova request {}", self.requests.len() + 1),
            method: Method::Get,
            url: String::new(),
            path_params: vec![],
            query: vec![],
            headers: vec![],
            body: Body::None,
            auth: Auth::None,
        };
        self.add_request(&req, window, cx);
        self.selected = self.requests.len() - 1;
        cx.notify();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = self.filter.read(cx).value().to_lowercase();
        let t = cx.theme();
        let (sidebar_bg, border, fg, muted, active_bg, hover_bg) = (
            t.sidebar,
            t.sidebar_border,
            t.sidebar_foreground,
            t.muted_foreground,
            t.sidebar_accent,
            t.list_hover,
        );
        let items = self.requests.iter().enumerate().filter_map(|(ix, view)| {
            let v = view.read(cx);
            let name = v.name();
            if !filter.is_empty() && !name.to_lowercase().contains(&filter) {
                return None;
            }
            let method = v.method(cx);
            let selected = ix == self.selected;
            Some(
                div()
                    .id(("req", ix))
                    .h_flex()
                    .h(px(32.))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .text_sm()
                    .when(selected, |d| {
                        d.bg(active_bg).border_l_2().border_color(theme::brand())
                    })
                    .when(!selected, |d| d.hover(|s| s.bg(hover_bg)))
                    .child(
                        div()
                            .w(px(52.))
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::method_color(method))
                            .child(method.as_str()),
                    )
                    .child(div().flex_1().truncate().text_color(fg).child(name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = ix;
                        cx.notify();
                    })),
            )
        });

        div()
            .v_flex()
            .size_full()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(border)
            .child(
                div()
                    .h_flex()
                    .h(px(48.))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .bg(theme::brand())
                    .text_color(black())
                    .font_weight(FontWeight::BOLD)
                    .child("☕ Caffeine")
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::NORMAL)
                            .child("Meu workspace"),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .h(px(40.))
                    .px_3()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(muted)
                    .child("Sem ambiente"),
            )
            .child(
                div()
                    .h_flex()
                    .p_2()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.filter).small()))
                    .child(
                        Button::new("new-request").small().label("+").on_click(
                            cx.listener(|this, _, window, cx| this.new_request(window, cx)),
                        ),
                    ),
            )
            .child(
                div()
                    .id("request-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .v_flex()
                    .children(items),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.requests.get(self.selected).cloned();
        div()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                h_resizable("workspace")
                    .child(
                        resizable_panel()
                            .size(px(260.))
                            .size_range(px(180.)..px(420.))
                            .child(self.render_sidebar(cx)),
                    )
                    .child(resizable_panel().children(current)),
            )
    }
}

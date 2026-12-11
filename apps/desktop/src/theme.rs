//! Cores próprias do Caffeine que o tema do gpui-kit não cobre.

use caffeine_core::Method;
use gpui_kit::{Hsla, hsla};

fn rgb(hex: u32) -> Hsla {
    gpui_kit::rgb(hex).into()
}

/// Cor do método na lista e na barra de URL.
pub fn method_color(m: Method) -> Hsla {
    match m {
        Method::Get => rgb(0x6cb6ff),
        Method::Post => rgb(0x57d9a3),
        Method::Put => rgb(0xf5a623),
        Method::Patch => rgb(0xc792ea),
        Method::Delete => rgb(0xff6b6b),
        Method::Head | Method::Options => rgb(0x9aa5b1),
    }
}

/// Cor do selo de status da resposta.
pub fn status_color(status: u16) -> Hsla {
    match status {
        200..=299 => rgb(0x2f9e5b),
        300..=399 => rgb(0x3b82c4),
        400..=499 => rgb(0xd9822b),
        _ => rgb(0xd64545),
    }
}

/// Cor de destaque do Caffeine (café com leite).
pub fn brand() -> Hsla {
    rgb(0xc8915a)
}

/// Mensagens recebidas no log de conexões.
pub fn received() -> Hsla {
    rgb(0x6cb6ff)
}

/// Conexão aberta.
pub fn connected() -> Hsla {
    rgb(0x2f9e5b)
}

pub fn error() -> Hsla {
    hsla(0., 0.65, 0.5, 1.)
}

/// Ajustes do Caffeine sobre o tema escuro do gpui-kit.
///
/// Regra de UI: toda modal escurece e "apaga" o fundo. O GPUI ainda não tem
/// desfoque de fundo (backdrop blur), então usamos um véu escuro forte.
pub fn apply_overrides(cx: &mut gpui_kit::App) {
    use gpui_kit::component::theme::Theme;
    let theme = Theme::global_mut(cx);
    let hover = hsla(30. / 360., 0.5, 0.62, 1.);
    let active = hsla(30. / 360., 0.5, 0.52, 1.);
    let on_brand = hsla(0., 0., 0.05, 1.);
    theme.overlay = hsla(0., 0., 0.02, 0.72);
    theme.primary = brand();
    theme.primary_hover = hover;
    theme.primary_active = active;
    theme.primary_foreground = on_brand;
    // Botões leem os "tokens", que guardam cor e fundo.
    let t = &mut theme.tokens;
    t.button_primary = brand().into();
    t.button_primary_hover = hover.into();
    t.button_primary_active = active.into();
    t.button_primary_foreground = on_brand.into();
}

/// Rótulo e cor do selo de uma request: o método no HTTP, "WS" ou "gRPC" nos outros.
pub fn request_tag(
    protocol: caffeine_core::Protocol,
    method: caffeine_core::Method,
) -> (&'static str, Hsla) {
    match protocol {
        caffeine_core::Protocol::Http => (method_short(method), method_color(method)),
        caffeine_core::Protocol::WebSocket => ("WS", rgb(0x4dd0e1)),
        caffeine_core::Protocol::Grpc => ("gRPC", rgb(0x8f9bff)),
    }
}

/// Rótulo curto do método na árvore ("DEL", "OPT"), para caber na coluna.
pub fn method_short(m: caffeine_core::Method) -> &'static str {
    match m {
        caffeine_core::Method::Delete => "DEL",
        caffeine_core::Method::Options => "OPT",
        caffeine_core::Method::Patch => "PATCH",
        other => other.as_str(),
    }
}

/// Cor do marcador de cada ambiente: o Base usa a cor da marca, os outros uma paleta.
/// `ix` conta a partir do Base (0), como na lista de ambientes.
pub fn env_color(ix: usize, is_base: bool) -> Hsla {
    if is_base {
        return brand();
    }
    const PALETTE: [u32; 6] = [0x6cb6ff, 0x57d9a3, 0xc792ea, 0xf5a623, 0xff6b6b, 0x4dd0e1];
    rgb(PALETTE[(ix + PALETTE.len() - 1) % PALETTE.len()])
}

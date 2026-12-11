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

pub fn error() -> Hsla {
    hsla(0., 0.65, 0.5, 1.)
}

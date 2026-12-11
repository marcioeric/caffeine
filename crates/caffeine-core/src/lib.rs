//! Núcleo do Caffeine: modelo de dados e resolução de variáveis.
//!
//! Esta crate não conhece UI, rede nem disco, para poder ser testada sozinha.

pub mod model;
pub mod vars;

pub use model::*;
pub use vars::{Scope, VarError, interpolate};

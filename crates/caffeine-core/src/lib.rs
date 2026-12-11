//! Núcleo do Caffeine: modelo de dados e resolução de variáveis.
//!
//! Esta crate não conhece UI, rede nem disco, para poder ser testada sozinha.

pub mod context;
pub mod model;
pub mod resolve;
pub mod vars;

pub use context::{descendant_folders, folder_chain, inherited_auth, merge_headers, scope_for};
pub use model::*;
pub use resolve::{ResolvedBody, ResolvedPart, ResolvedRequest, path_param_names, resolve};
pub use vars::{Scope, VarError, interpolate};

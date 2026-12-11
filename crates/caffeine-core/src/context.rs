//! Monta o contexto de envio de uma request a partir da árvore e dos ambientes:
//! quais variáveis valem e qual autenticação é herdada.

use crate::model::{Auth, Environment, Folder, Id, KeyValue};
use crate::vars::Scope;

/// Pastas do pai mais próximo até a raiz. Para em ciclos ou pais inexistentes.
pub fn folder_chain(parent: Option<Id>, folders: &[Folder]) -> Vec<&Folder> {
    let mut chain: Vec<&Folder> = Vec::new();
    let mut cur = parent;
    while let Some(id) = cur {
        let Some(folder) = folders.iter().find(|f| f.id == id) else {
            break;
        };
        if chain.iter().any(|f| f.id == id) {
            break;
        }
        chain.push(folder);
        cur = folder.parent;
    }
    chain
}

/// Variáveis visíveis para um item dentro de `parent`. Precedência:
/// pastas (mais próxima primeiro), ambiente ativo, ambiente base.
pub fn scope_for(
    parent: Option<Id>,
    folders: &[Folder],
    environments: &[Environment],
    active: Option<Id>,
) -> Scope {
    let mut scope = Scope::new();
    for folder in folder_chain(parent, folders) {
        scope.push_layer(&folder.variables);
    }
    if let Some(env) = environments
        .iter()
        .find(|e| Some(e.id) == active && !e.is_base)
    {
        scope.push_layer(&env.variables);
    }
    for env in environments.iter().filter(|e| e.is_base) {
        scope.push_layer(&env.variables);
    }
    scope
}

/// Autenticação que uma request em [`Auth::Inherit`] recebe da sua pasta.
pub fn inherited_auth(parent: Option<Id>, folders: &[Folder]) -> Auth {
    folder_chain(parent, folders)
        .into_iter()
        .map(|f| &f.auth)
        .find(|a| !matches!(a, Auth::Inherit))
        .cloned()
        .unwrap_or(Auth::None)
}

/// Headers que as pastas passam para uma request dentro de `parent`, já
/// combinados: a pasta mais próxima vence, e os da própria request vencem todos.
/// Nomes de header não diferenciam maiúsculas.
pub fn merge_headers(parent: Option<Id>, folders: &[Folder], own: &[KeyValue]) -> Vec<KeyValue> {
    let active = |kv: &&KeyValue| kv.enabled && !kv.key.trim().is_empty();
    let mut taken: Vec<String> = own
        .iter()
        .filter(active)
        .map(|kv| kv.key.trim().to_ascii_lowercase())
        .collect();
    let mut inherited = Vec::new();
    for folder in folder_chain(parent, folders) {
        for kv in folder.headers.iter().filter(active) {
            let name = kv.key.trim().to_ascii_lowercase();
            if !taken.contains(&name) {
                taken.push(name);
                inherited.push(kv.clone());
            }
        }
    }
    inherited.extend(own.iter().cloned());
    inherited
}

/// IDs de uma pasta e de todas as suas descendentes.
pub fn descendant_folders(root: Id, folders: &[Folder]) -> Vec<Id> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let cur = out[i];
        let children: Vec<Id> = folders
            .iter()
            .filter(|f| f.parent == Some(cur) && !out.contains(&f.id))
            .map(|f| f.id)
            .collect();
        out.extend(children);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Variable;
    use crate::vars::interpolate;

    fn var(k: &str, v: &str) -> Variable {
        Variable {
            key: k.into(),
            value: v.into(),
            secret: false,
            enabled: true,
        }
    }

    fn kv(k: &str, v: &str) -> KeyValue {
        KeyValue {
            key: k.into(),
            value: v.into(),
            enabled: true,
        }
    }

    #[test]
    fn headers_come_from_folders_and_request_wins() {
        let mut root = folder("raiz", None, vec![], Auth::Inherit);
        root.headers = vec![kv("X-Time", "raiz"), kv("Accept", "text/plain")];
        let mut child = folder("filha", Some(root.id), vec![], Auth::Inherit);
        child.headers = vec![kv("x-time", "filha")];
        let folders = vec![root, child.clone()];
        let own = vec![kv("ACCEPT", "application/json")];
        let merged = merge_headers(Some(child.id), &folders, &own);
        assert_eq!(
            merged,
            vec![kv("x-time", "filha"), kv("ACCEPT", "application/json")]
        );
        assert_eq!(merge_headers(None, &folders, &own), own);
    }

    fn folder(name: &str, parent: Option<Id>, vars: Vec<Variable>, auth: Auth) -> Folder {
        Folder {
            id: Id::new(),
            parent,
            order: "a".into(),
            name: name.into(),
            headers: vec![],
            auth,
            variables: vars,
        }
    }

    fn env(name: &str, base: bool, vars: Vec<Variable>) -> Environment {
        Environment {
            id: Id::new(),
            name: name.into(),
            is_base: base,
            color: None,
            variables: vars,
        }
    }

    #[test]
    fn precedence_is_folder_then_active_env_then_base() {
        let root = folder("api", None, vec![var("v", "folder-root")], Auth::Inherit);
        let child = folder("users", Some(root.id), vec![], Auth::Inherit);
        let base = env(
            "Base",
            true,
            vec![var("host", "base"), var("v", "base"), var("x", "bx")],
        );
        let dev = env("Dev", false, vec![var("host", "dev")]);
        let folders = vec![root, child.clone()];
        let envs = vec![base, dev.clone()];

        let s = scope_for(Some(child.id), &folders, &envs, Some(dev.id));
        assert_eq!(
            interpolate("{{host}} {{v}} {{x}}", &s).unwrap(),
            "dev folder-root bx"
        );

        let none = scope_for(None, &folders, &envs, None);
        assert_eq!(interpolate("{{host}} {{v}}", &none).unwrap(), "base base");
    }

    #[test]
    fn auth_comes_from_nearest_folder_that_sets_it() {
        let root = folder("api", None, vec![], Auth::Bearer { token: "t".into() });
        let child = folder("users", Some(root.id), vec![], Auth::Inherit);
        let folders = vec![root, child.clone()];
        assert_eq!(
            inherited_auth(Some(child.id), &folders),
            Auth::Bearer { token: "t".into() }
        );
        assert_eq!(inherited_auth(None, &folders), Auth::None);
    }

    #[test]
    fn chain_survives_cycles_and_finds_descendants() {
        let mut a = folder("a", None, vec![], Auth::Inherit);
        let b = folder("b", Some(a.id), vec![], Auth::Inherit);
        a.parent = Some(b.id);
        let c = folder("c", Some(b.id), vec![], Auth::Inherit);
        let folders = vec![a.clone(), b.clone(), c.clone()];
        assert_eq!(folder_chain(Some(c.id), &folders).len(), 3);
        let mut d = descendant_folders(b.id, &folders);
        d.sort();
        let mut expected = vec![a.id, b.id, c.id];
        expected.sort();
        assert_eq!(d, expected);
    }
}

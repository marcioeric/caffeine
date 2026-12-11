//! Workspace do Caffeine em disco.
//!
//! Um workspace é uma pasta comum. Cada entidade mora no seu próprio arquivo
//! YAML, nomeado pelo ID, para que renomear ou mover uma request não mude
//! arquivos de lugar e duas mudanças diferentes nunca disputem o mesmo arquivo:
//!
//! ```text
//! meu-workspace/
//!   caffeine.yaml              metadados do workspace
//!   environments/<id>.yaml
//!   folders/<id>.yaml          a árvore vem do campo `parent`
//!   requests/<id>.yaml
//!   .local/                    só desta máquina, nunca sincroniza
//!     state.yaml               ambiente ativo etc.
//!     history.sqlite           histórico de respostas
//!     secrets.yaml             segredos, só se o cofre do sistema faltar
//! ```

mod history;
mod vault;

pub use history::{History, HistoryEntry, HistorySummary, NewEntry};
#[cfg(feature = "system-vault")]
pub use vault::SystemVault;
pub use vault::{FileVault, SecretMap, SecretVault, VaultKind};

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use caffeine_core::{Environment, Folder, Id, Request, Workspace};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Versão atual do formato em disco.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("erro de arquivo em {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("YAML inválido em {path}: {source}")]
    Yaml {
        path: PathBuf,
        source: serde_yaml_ng::Error,
    },
    #[error("{path} foi salvo por uma versão mais nova do Caffeine (formato {found})")]
    TooNew { path: PathBuf, found: u32 },
    #[error("erro no cofre de segredos: {0}")]
    Vault(String),
    #[error("erro no histórico: {0}")]
    History(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Estado que só vale nesta máquina.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalState {
    #[serde(default)]
    pub active_environment: Option<Id>,
}

/// Tudo o que foi lido de um workspace.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceData {
    pub workspace: Workspace,
    pub folders: Vec<Folder>,
    pub requests: Vec<Request>,
    pub environments: Vec<Environment>,
    pub local: LocalState,
}

pub struct Store {
    root: PathBuf,
    vault: Box<dyn SecretVault>,
    history: History,
    /// Por que o cofre do sistema não foi usado, se não foi.
    vault_fallback: Option<String>,
}

const FOLDERS: &str = "folders";
const REQUESTS: &str = "requests";
const ENVIRONMENTS: &str = "environments";
const LOCAL: &str = ".local";

impl Store {
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Abre o workspace em `root`, criando um novo (com ambiente base) se a pasta
    /// ainda não tiver um.
    /// Segredos ficam em `.local/secrets.yaml`.
    pub fn open_or_create(root: impl Into<PathBuf>, name: &str) -> Result<(Self, WorkspaceData)> {
        Self::open_with(root, name, VaultKind::File)
    }

    /// Como [`Store::open_or_create`], escolhendo o cofre dos segredos. Com
    /// [`VaultKind::System`], segredos que estavam no arquivo local migram para o cofre.
    pub fn open_with(
        root: impl Into<PathBuf>,
        name: &str,
        kind: VaultKind,
    ) -> Result<(Self, WorkspaceData)> {
        let root: PathBuf = root.into();
        let history = History::open(&root.join(LOCAL).join("history.sqlite"))?;
        let file_vault = || Box::new(FileVault::new(root.join(LOCAL).join("secrets.yaml")));
        let mut store = Self {
            vault: file_vault(),
            root: root.clone(),
            history,
            vault_fallback: None,
        };
        store.create_if_missing(name)?;
        if kind == VaultKind::System {
            let workspace: Workspace = read_yaml(&root.join("caffeine.yaml"))?;
            match system_vault(&workspace.id.to_string()) {
                Ok(vault) => {
                    store.migrate_secrets(vault.as_ref())?;
                    store.vault = vault;
                }
                Err(why) => store.vault_fallback = Some(why),
            }
        }
        let data = store.load()?;
        Ok((store, data))
    }

    /// Cofre em uso (para testes e para trocar de cofre).
    pub fn with_vault(mut self, vault: Box<dyn SecretVault>) -> Result<Self> {
        self.migrate_secrets(vault.as_ref())?;
        self.vault = vault;
        Ok(self)
    }

    pub fn vault_label(&self) -> &'static str {
        self.vault.label()
    }

    pub fn vault_fallback(&self) -> Option<&str> {
        self.vault_fallback.as_deref()
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    /// Move os segredos do arquivo local para `target` e apaga o arquivo.
    fn migrate_secrets(&self, target: &dyn SecretVault) -> Result<()> {
        let file = FileVault::new(self.root.join(LOCAL).join("secrets.yaml"));
        if !file.exists() {
            return Ok(());
        }
        for (scope, values) in file.read_all()? {
            target.save(&scope, &values)?;
        }
        file.delete_file()
    }

    fn create_if_missing(&self, name: &str) -> Result<()> {
        let store = self;
        if !store.root.join("caffeine.yaml").exists() {
            let workspace = Workspace {
                id: Id::new(),
                name: name.to_string(),
                format_version: FORMAT_VERSION,
            };
            store.save_workspace(&workspace)?;
            let base = Environment {
                id: Id::new(),
                name: "Base".into(),
                is_base: true,
                color: None,
                variables: vec![],
            };
            store.save_environment(&base)?;
        }
        Ok(())
    }

    pub fn load(&self) -> Result<WorkspaceData> {
        let path = self.root.join("caffeine.yaml");
        let workspace: Workspace = read_yaml(&path)?;
        if workspace.format_version > FORMAT_VERSION {
            return Err(StoreError::TooNew {
                path,
                found: workspace.format_version,
            });
        }
        let mut folders: Vec<Folder> = self.read_dir(FOLDERS)?;
        let mut requests: Vec<Request> = self.read_dir(REQUESTS)?;
        let mut environments: Vec<Environment> = self.read_dir(ENVIRONMENTS)?;
        folders.sort_by(|a, b| a.order.cmp(&b.order).then(a.id.cmp(&b.id)));
        requests.sort_by(|a, b| a.order.cmp(&b.order).then(a.id.cmp(&b.id)));
        environments.sort_by(|a, b| b.is_base.cmp(&a.is_base).then(a.name.cmp(&b.name)));

        for env in &mut environments {
            if !env.variables.iter().any(|v| v.secret) {
                continue;
            }
            if let Some(values) = self.vault.load(&env.id.to_string())? {
                for var in env.variables.iter_mut().filter(|v| v.secret) {
                    if let Some(v) = values.get(&var.key) {
                        var.value = v.clone();
                    }
                }
            }
        }

        let local_path = self.root.join(LOCAL).join("state.yaml");
        let local = if local_path.exists() {
            read_yaml(&local_path)?
        } else {
            LocalState::default()
        };
        Ok(WorkspaceData {
            workspace,
            folders,
            requests,
            environments,
            local,
        })
    }

    pub fn save_workspace(&self, w: &Workspace) -> Result<()> {
        write_yaml(&self.root.join("caffeine.yaml"), w)
    }

    pub fn save_request(&self, r: &Request) -> Result<()> {
        write_yaml(&self.entity_path(REQUESTS, r.id), r)
    }

    pub fn delete_request(&self, id: Id) -> Result<()> {
        remove(&self.entity_path(REQUESTS, id))
    }

    pub fn save_folder(&self, f: &Folder) -> Result<()> {
        write_yaml(&self.entity_path(FOLDERS, f.id), f)
    }

    pub fn delete_folder(&self, id: Id) -> Result<()> {
        remove(&self.entity_path(FOLDERS, id))
    }

    /// Salva o ambiente. Valores de variáveis secretas vão para `.local/`,
    /// nunca para o arquivo que sincroniza.
    pub fn save_environment(&self, env: &Environment) -> Result<()> {
        let mut public = env.clone();
        let mut secret_values = BTreeMap::new();
        for var in public.variables.iter_mut().filter(|v| v.secret) {
            secret_values.insert(var.key.clone(), std::mem::take(&mut var.value));
        }
        // Segredo primeiro: se o cofre falhar, o YAML não perde o valor sem guardá-lo.
        self.vault.save(&env.id.to_string(), &secret_values)?;
        write_yaml(&self.entity_path(ENVIRONMENTS, env.id), &public)
    }

    pub fn delete_environment(&self, id: Id) -> Result<()> {
        remove(&self.entity_path(ENVIRONMENTS, id))?;
        self.vault.remove(&id.to_string())
    }

    pub fn save_local_state(&self, state: &LocalState) -> Result<()> {
        write_yaml(&self.root.join(LOCAL).join("state.yaml"), state)
    }

    fn entity_path(&self, dir: &str, id: Id) -> PathBuf {
        self.root.join(dir).join(format!("{id}.yaml"))
    }

    fn read_dir<T: DeserializeOwned>(&self, dir: &str) -> Result<Vec<T>> {
        let path = self.root.join(dir);
        let entries = match fs::read_dir(&path) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(source) => return Err(StoreError::Io { path, source }),
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| StoreError::Io {
                path: path.clone(),
                source,
            })?;
            let p = entry.path();
            if p.extension().is_some_and(|e| e == "yaml") {
                out.push(read_yaml(&p)?);
            }
        }
        Ok(out)
    }
}

#[cfg(feature = "system-vault")]
fn system_vault(workspace: &str) -> std::result::Result<Box<dyn SecretVault>, String> {
    SystemVault::connect(workspace).map(|v| Box::new(v) as Box<dyn SecretVault>)
}

#[cfg(not(feature = "system-vault"))]
fn system_vault(_: &str) -> std::result::Result<Box<dyn SecretVault>, String> {
    Err("compilado sem suporte ao cofre do sistema".into())
}

pub(crate) fn read_yaml<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = fs::read_to_string(path).map_err(|source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_yaml_ng::from_str(&text).map_err(|source| StoreError::Yaml {
        path: path.to_path_buf(),
        source,
    })
}

/// Grava num arquivo temporário e renomeia, para nunca deixar um YAML pela metade.
pub(crate) fn write_yaml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let io_err = |source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    };
    let text = serde_yaml_ng::to_string(value).map_err(|source| StoreError::Yaml {
        path: path.to_path_buf(),
        source,
    })?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io_err)?;
    }
    let tmp = path.with_extension("yaml.tmp");
    fs::write(&tmp, text).map_err(io_err)?;
    fs::rename(&tmp, path).map_err(io_err)
}

pub(crate) fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(StoreError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caffeine_core::{Auth, Body, KeyValue, Method, Variable};

    fn request(name: &str, parent: Option<Id>, order: &str) -> Request {
        Request {
            protocol: Default::default(),
            grpc: None,
            id: Id::new(),
            parent,
            order: order.into(),
            name: name.into(),
            method: Method::Post,
            url: "{{host}}/clientes/:uid".into(),
            path_params: vec![KeyValue {
                key: "uid".into(),
                value: "1".into(),
                enabled: true,
            }],
            query: vec![],
            headers: vec![KeyValue {
                key: "Accept".into(),
                value: "*/*".into(),
                enabled: false,
            }],
            body: Body::Json {
                text: "{\n  \"a\": 1\n}".into(),
            },
            auth: Auth::Bearer {
                token: "{{token}}".into(),
            },
        }
    }

    #[test]
    fn creates_workspace_with_base_environment() {
        let dir = tempfile::tempdir().unwrap();
        let (_, data) = Store::open_or_create(dir.path(), "Meu workspace").unwrap();
        assert_eq!(data.workspace.name, "Meu workspace");
        assert_eq!(data.environments.len(), 1);
        assert!(data.environments[0].is_base);
        assert!(data.requests.is_empty());
    }

    #[test]
    fn round_trips_folders_and_requests_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open_or_create(dir.path(), "w").unwrap();
        let folder = Folder {
            id: Id::new(),
            parent: None,
            order: "a".into(),
            name: "Clientes".into(),
            headers: vec![],
            auth: Auth::Inherit,
            variables: vec![],
        };
        store.save_folder(&folder).unwrap();
        let second = request("Segunda", Some(folder.id), "b");
        let first = request("Primeira", Some(folder.id), "a");
        store.save_request(&second).unwrap();
        store.save_request(&first).unwrap();

        let data = store.load().unwrap();
        assert_eq!(data.folders, vec![folder]);
        assert_eq!(data.requests, vec![first.clone(), second]);

        store.delete_request(first.id).unwrap();
        assert_eq!(store.load().unwrap().requests.len(), 1);
    }

    #[test]
    fn secret_values_stay_out_of_synced_files() {
        let dir = tempfile::tempdir().unwrap();
        let (store, data) = Store::open_or_create(dir.path(), "w").unwrap();
        let mut env = data.environments[0].clone();
        env.variables = vec![
            Variable {
                key: "host".into(),
                value: "api.dev".into(),
                secret: false,
                enabled: true,
            },
            Variable {
                key: "token".into(),
                value: "s3gr3d0".into(),
                secret: true,
                enabled: true,
            },
        ];
        store.save_environment(&env).unwrap();

        let synced =
            fs::read_to_string(dir.path().join(format!("environments/{}.yaml", env.id))).unwrap();
        assert!(synced.contains("api.dev"));
        assert!(!synced.contains("s3gr3d0"));

        let loaded = store.load().unwrap();
        assert_eq!(loaded.environments[0].variables, env.variables);
    }

    #[test]
    fn secrets_go_to_the_vault_and_migrate_from_the_file() {
        use crate::vault::MemoryVault;
        let dir = tempfile::tempdir().unwrap();
        let (store, data) = Store::open_or_create(dir.path(), "w").unwrap();
        let mut env = data.environments[0].clone();
        env.variables = vec![Variable {
            key: "token".into(),
            value: "s3gr3d0".into(),
            secret: true,
            enabled: true,
        }];
        store.save_environment(&env).unwrap();
        let file = dir.path().join(".local/secrets.yaml");
        assert!(file.exists());

        // Trocar para outro cofre leva os segredos junto e apaga o arquivo.
        let vault = std::rc::Rc::new(MemoryVault::default());
        struct Shared(std::rc::Rc<MemoryVault>);
        impl SecretVault for Shared {
            fn label(&self) -> &'static str {
                self.0.label()
            }
            fn load(&self, s: &str) -> Result<Option<SecretMap>> {
                self.0.load(s)
            }
            fn save(&self, s: &str, v: &SecretMap) -> Result<()> {
                self.0.save(s, v)
            }
            fn remove(&self, s: &str) -> Result<()> {
                self.0.remove(s)
            }
        }
        let store = store.with_vault(Box::new(Shared(vault.clone()))).unwrap();
        assert!(!file.exists());
        assert_eq!(vault.data.borrow()[&env.id.to_string()]["token"], "s3gr3d0");
        assert_eq!(
            store.load().unwrap().environments[0].variables,
            env.variables
        );

        store.delete_environment(env.id).unwrap();
        assert!(vault.data.borrow().is_empty());
    }

    #[test]
    fn history_lives_in_the_local_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = Store::open_or_create(dir.path(), "w").unwrap();
        assert!(dir.path().join(".local/history.sqlite").exists());
        assert!(store.history().list(Id::new()).unwrap().is_empty());
    }

    #[test]
    fn local_state_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let (store, data) = Store::open_or_create(dir.path(), "w").unwrap();
        let state = LocalState {
            active_environment: Some(data.environments[0].id),
        };
        store.save_local_state(&state).unwrap();
        assert_eq!(store.load().unwrap().local, state);
    }

    #[test]
    fn rejects_newer_format() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mut data) = Store::open_or_create(dir.path(), "w").unwrap();
        data.workspace.format_version = FORMAT_VERSION + 1;
        store.save_workspace(&data.workspace).unwrap();
        assert!(matches!(store.load(), Err(StoreError::TooNew { .. })));
    }

    #[test]
    fn reopening_keeps_existing_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let (_, first) = Store::open_or_create(dir.path(), "w").unwrap();
        let (_, again) = Store::open_or_create(dir.path(), "outro nome").unwrap();
        assert_eq!(first.workspace, again.workspace);
    }
}

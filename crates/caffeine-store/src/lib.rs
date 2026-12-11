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
//!     secrets.yaml             valores de variáveis secretas
//! ```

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

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

const FOLDERS: &str = "folders";
const REQUESTS: &str = "requests";
const ENVIRONMENTS: &str = "environments";
const LOCAL: &str = ".local";

type Secrets = BTreeMap<String, BTreeMap<String, String>>;

impl Store {
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Abre o workspace em `root`, criando um novo (com ambiente base) se a pasta
    /// ainda não tiver um.
    pub fn open_or_create(root: impl Into<PathBuf>, name: &str) -> Result<(Self, WorkspaceData)> {
        let store = Self { root: root.into() };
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
        let data = store.load()?;
        Ok((store, data))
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

        let secrets = self.read_secrets()?;
        for env in &mut environments {
            if let Some(values) = secrets.get(&env.id.to_string()) {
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
        write_yaml(&self.entity_path(ENVIRONMENTS, env.id), &public)?;

        let mut secrets = self.read_secrets()?;
        let key = env.id.to_string();
        if secret_values.is_empty() {
            if secrets.remove(&key).is_none() {
                return Ok(());
            }
        } else {
            secrets.insert(key, secret_values);
        }
        write_yaml(&self.secrets_path(), &secrets)
    }

    pub fn delete_environment(&self, id: Id) -> Result<()> {
        remove(&self.entity_path(ENVIRONMENTS, id))?;
        let mut secrets = self.read_secrets()?;
        if secrets.remove(&id.to_string()).is_some() {
            write_yaml(&self.secrets_path(), &secrets)?;
        }
        Ok(())
    }

    pub fn save_local_state(&self, state: &LocalState) -> Result<()> {
        write_yaml(&self.root.join(LOCAL).join("state.yaml"), state)
    }

    fn entity_path(&self, dir: &str, id: Id) -> PathBuf {
        self.root.join(dir).join(format!("{id}.yaml"))
    }

    fn secrets_path(&self) -> PathBuf {
        self.root.join(LOCAL).join("secrets.yaml")
    }

    fn read_secrets(&self) -> Result<Secrets> {
        let path = self.secrets_path();
        if path.exists() {
            read_yaml(&path)
        } else {
            Ok(Secrets::new())
        }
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

fn read_yaml<T: DeserializeOwned>(path: &Path) -> Result<T> {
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
fn write_yaml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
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

fn remove(path: &Path) -> Result<()> {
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

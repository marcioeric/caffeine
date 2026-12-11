//! Onde moram os valores das variáveis secretas.
//!
//! Os YAML do workspace sincronizam; segredo nunca vai para eles. Cada ambiente
//! guarda os seus valores secretos num cofre, como um mapa `variável → valor`:
//!
//! - [`SystemVault`]: cofre do sistema (Keychain no macOS, Credential Manager no
//!   Windows, Secret Service no Linux). É o padrão do app.
//! - [`FileVault`]: arquivo `.local/secrets.yaml`, só desta máquina. Usado quando o
//!   cofre do sistema não está disponível e nos testes.

use std::collections::BTreeMap;
use std::path::PathBuf;

#[cfg(feature = "system-vault")]
use crate::StoreError;
use crate::{Result, read_yaml, remove, write_yaml};

/// Valores secretos de um ambiente.
pub type SecretMap = BTreeMap<String, String>;

pub trait SecretVault {
    /// Nome curto para mostrar na tela ("cofre do sistema", "arquivo local").
    fn label(&self) -> &'static str;
    fn load(&self, scope: &str) -> Result<Option<SecretMap>>;
    fn save(&self, scope: &str, values: &SecretMap) -> Result<()>;
    fn remove(&self, scope: &str) -> Result<()>;
}

/// Qual cofre o [`crate::Store`] deve tentar usar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultKind {
    File,
    /// Cofre do sistema; cai para [`FileVault`] se não estiver disponível.
    System,
}

pub struct FileVault {
    path: PathBuf,
}

impl FileVault {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub(crate) fn read_all(&self) -> Result<BTreeMap<String, SecretMap>> {
        if self.path.exists() {
            read_yaml(&self.path)
        } else {
            Ok(BTreeMap::new())
        }
    }

    fn write_all(&self, all: &BTreeMap<String, SecretMap>) -> Result<()> {
        if all.is_empty() {
            remove(&self.path)
        } else {
            write_yaml(&self.path, all)
        }
    }

    pub(crate) fn exists(&self) -> bool {
        self.path.exists()
    }

    pub(crate) fn delete_file(&self) -> Result<()> {
        remove(&self.path)
    }
}

impl SecretVault for FileVault {
    fn label(&self) -> &'static str {
        "arquivo local"
    }

    fn load(&self, scope: &str) -> Result<Option<SecretMap>> {
        Ok(self.read_all()?.remove(scope))
    }

    fn save(&self, scope: &str, values: &SecretMap) -> Result<()> {
        let mut all = self.read_all()?;
        if values.is_empty() {
            if all.remove(scope).is_none() {
                return Ok(());
            }
        } else {
            all.insert(scope.to_string(), values.clone());
        }
        self.write_all(&all)
    }

    fn remove(&self, scope: &str) -> Result<()> {
        let mut all = self.read_all()?;
        if all.remove(scope).is_some() {
            self.write_all(&all)?;
        }
        Ok(())
    }
}

/// Cofre do sistema. Uma entrada por ambiente: serviço `caffeine`, usuário
/// `<workspace>/<ambiente>`, valor em JSON.
#[cfg(feature = "system-vault")]
pub struct SystemVault {
    workspace: String,
}

#[cfg(feature = "system-vault")]
impl SystemVault {
    const SERVICE: &'static str = "caffeine";

    /// Conecta ao cofre e confirma que ele responde, gravando e apagando uma entrada de teste.
    pub fn connect(workspace: &str) -> std::result::Result<Self, String> {
        let probe = keyring::Entry::new(Self::SERVICE, &format!("{workspace}/probe"))
            .map_err(|e| e.to_string())?;
        probe.set_password("ok").map_err(|e| e.to_string())?;
        let _ = probe.delete_credential();
        Ok(Self {
            workspace: workspace.to_string(),
        })
    }

    fn entry(&self, scope: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(Self::SERVICE, &format!("{}/{scope}", self.workspace))
            .map_err(|e| StoreError::Vault(e.to_string()))
    }
}

#[cfg(feature = "system-vault")]
impl SecretVault for SystemVault {
    fn label(&self) -> &'static str {
        "cofre do sistema"
    }

    fn load(&self, scope: &str) -> Result<Option<SecretMap>> {
        match self.entry(scope)?.get_password() {
            Ok(json) => serde_json::from_str(&json)
                .map(Some)
                .map_err(|e| StoreError::Vault(e.to_string())),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(StoreError::Vault(e.to_string())),
        }
    }

    fn save(&self, scope: &str, values: &SecretMap) -> Result<()> {
        if values.is_empty() {
            return SecretVault::remove(self, scope);
        }
        let json = serde_json::to_string(values).map_err(|e| StoreError::Vault(e.to_string()))?;
        self.entry(scope)?
            .set_password(&json)
            .map_err(|e| StoreError::Vault(e.to_string()))
    }

    fn remove(&self, scope: &str) -> Result<()> {
        match self.entry(scope)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(StoreError::Vault(e.to_string())),
        }
    }
}

/// Cofre em memória, para testes.
#[cfg(test)]
#[derive(Default)]
pub struct MemoryVault {
    pub data: std::cell::RefCell<BTreeMap<String, SecretMap>>,
}

#[cfg(test)]
impl SecretVault for MemoryVault {
    fn label(&self) -> &'static str {
        "memória"
    }
    fn load(&self, scope: &str) -> Result<Option<SecretMap>> {
        Ok(self.data.borrow().get(scope).cloned())
    }
    fn save(&self, scope: &str, values: &SecretMap) -> Result<()> {
        if values.is_empty() {
            self.data.borrow_mut().remove(scope);
        } else {
            self.data
                .borrow_mut()
                .insert(scope.to_string(), values.clone());
        }
        Ok(())
    }
    fn remove(&self, scope: &str) -> Result<()> {
        self.data.borrow_mut().remove(scope);
        Ok(())
    }
}

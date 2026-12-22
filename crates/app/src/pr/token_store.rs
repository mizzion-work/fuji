//! Tokens the user typed into the sign-in panel, in the system's secret
//! store under service `fuji-forge`, account `{provider}:{host}`: the login
//! Keychain on macOS, Credential Manager on Windows, the Secret Service
//! (GNOME Keyring, KWallet) on Linux. Where there is none (a Linux session
//! without a keyring, other systems) they live in memory until Fuji quits.

use forge::ProviderKind;

/// Keychain service name.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux", windows)),
    allow(dead_code)
)]
const SERVICE: &str = "fuji-forge";

/// Account name for a provider and host.
pub fn account(kind: ProviderKind, host: &str) -> String {
    let p = match kind {
        ProviderKind::GitHub => "github",
        ProviderKind::GitLab => "gitlab",
        ProviderKind::Bitbucket => "bitbucket",
        ProviderKind::Azure => "azure",
    };
    format!("{p}:{}", host.to_ascii_lowercase())
}

/// Where saved tokens live, for the sign-in panel.
pub fn storage_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "your login Keychain"
    } else if cfg!(windows) {
        "Windows Credential Manager"
    } else if cfg!(target_os = "linux") {
        "your keyring (or memory until Fuji quits if there is none)"
    } else {
        "memory until Fuji quits"
    }
}

#[cfg(any(target_os = "macos", windows))]
mod imp {
    pub use super::keychain::{delete, load, save};
}

/// The system's secret store, through `keyring`.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod keychain {
    use super::SERVICE;

    pub fn load(account: &str) -> Option<String> {
        keyring::Entry::new(SERVICE, account)
            .ok()?
            .get_password()
            .ok()
            .filter(|t| !t.is_empty())
    }

    pub fn save(account: &str, token: &str) -> Result<(), String> {
        keyring::Entry::new(SERVICE, account)
            .and_then(|e| e.set_password(token))
            .map_err(|e| e.to_string())
    }

    pub fn delete(account: &str) {
        if let Ok(e) = keyring::Entry::new(SERVICE, account) {
            let _ = e.delete_credential();
        }
    }
}

/// Tokens kept for this session only.
#[cfg(not(any(target_os = "macos", windows)))]
mod memory {
    use std::collections::HashMap;
    use std::sync::LazyLock;

    use parking_lot::Mutex;

    static TOKENS: LazyLock<Mutex<HashMap<String, String>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    pub fn load(account: &str) -> Option<String> {
        TOKENS.lock().get(account).cloned()
    }

    pub fn save(account: &str, token: &str) -> Result<(), String> {
        TOKENS.lock().insert(account.to_string(), token.to_string());
        Ok(())
    }

    pub fn delete(account: &str) {
        TOKENS.lock().remove(account);
    }
}

/// Linux: the Secret Service when the session has one, else memory.
#[cfg(target_os = "linux")]
mod imp {
    use super::{keychain, memory};

    pub fn load(account: &str) -> Option<String> {
        memory::load(account).or_else(|| keychain::load(account))
    }

    pub fn save(account: &str, token: &str) -> Result<(), String> {
        match keychain::save(account, token) {
            Ok(()) => {
                memory::delete(account);
                Ok(())
            }
            Err(e) => {
                log::warn!("no keyring to save the token in ({e}); keeping it until Fuji quits");
                memory::save(account, token)
            }
        }
    }

    pub fn delete(account: &str) {
        memory::delete(account);
        keychain::delete(account);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod imp {
    pub use super::memory::{delete, load, save};
}

/// The saved token for `host`, if any. Blocking (Keychain): call it on the
/// background executor.
pub fn load(kind: ProviderKind, host: &str) -> Option<String> {
    imp::load(&account(kind, host))
}

/// Saves a token. Blocking.
pub fn save(kind: ProviderKind, host: &str, token: &str) -> Result<(), String> {
    imp::save(&account(kind, host), token)
}

/// Forgets a saved token. Blocking.
pub fn delete(kind: ProviderKind, host: &str) {
    imp::delete(&account(kind, host))
}

/// The account Linear's API key is kept under (the worktree board's
/// issues).
const LINEAR: &str = "linear:api.linear.app";

/// Linear's API key: `LINEAR_API_KEY`, else the saved one. Blocking.
pub fn linear_key() -> Option<String> {
    std::env::var(forge::issues::LINEAR_ENV)
        .ok()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .or_else(|| imp::load(LINEAR))
}

/// Saves Linear's API key. Blocking.
pub fn save_linear_key(key: &str) -> Result<(), String> {
    imp::save(LINEAR, key.trim())
}

/// Forgets the saved Linear API key. Blocking.
pub fn delete_linear_key() {
    imp::delete(LINEAR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_names() {
        assert_eq!(
            account(ProviderKind::GitHub, "GitHub.com"),
            "github:github.com"
        );
        assert_eq!(
            account(ProviderKind::Azure, "dev.azure.com"),
            "azure:dev.azure.com"
        );
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn memory_store_round_trip() {
        let a = account(ProviderKind::GitLab, "store-test.invalid");
        let b = account(ProviderKind::GitHub, "store-test.invalid");
        assert_eq!(memory::load(&a), None);
        memory::save(&a, "abc").unwrap();
        assert_eq!(memory::load(&a).as_deref(), Some("abc"));
        assert_eq!(memory::load(&b), None);
        memory::delete(&a);
        assert_eq!(memory::load(&a), None);
    }
}

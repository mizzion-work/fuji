//! Tokens the user typed into the sign-in panel. On macOS they go to the
//! login Keychain (service `fuji-forge`, account `{provider}:{host}`); on
//! other systems they live in memory for this session only.

use forge::ProviderKind;

/// Keychain service name.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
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
    } else {
        "memory until Fuji quits"
    }
}

#[cfg(target_os = "macos")]
mod imp {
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

#[cfg(not(target_os = "macos"))]
mod imp {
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

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn memory_store_round_trip() {
        let host = "store-test.invalid";
        assert_eq!(load(ProviderKind::GitLab, host), None);
        save(ProviderKind::GitLab, host, "abc").unwrap();
        assert_eq!(load(ProviderKind::GitLab, host).as_deref(), Some("abc"));
        assert_eq!(load(ProviderKind::GitHub, host), None);
        delete(ProviderKind::GitLab, host);
        assert_eq!(load(ProviderKind::GitLab, host), None);
    }
}

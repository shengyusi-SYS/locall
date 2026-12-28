use crate::HostError;
use std::path::Path;

#[cfg(any(target_os = "android", target_os = "ios"))]
fn unavailable() -> HostError {
    HostError::Failure {
        code: "IDENTITY_UNAVAILABLE".into(),
        reason: "Secure storage unavailable. Unlock the device and check the app’s signing and permissions".into(),
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn load(directory: &Path) -> Result<Option<[u8; 32]>, HostError> {
    use std::{collections::HashMap, sync::Arc};
    const SERVICE: &str = "fun.eztools.locall.identity";
    let store: Arc<keyring_core::CredentialStore> = {
        #[cfg(target_os = "ios")]
        {
            apple_native_keyring_store::protected::Store::new().map_err(|_| unavailable())?
        }
        #[cfg(target_os = "android")]
        {
            android_native_keyring_store::Store::new_with_configuration(&HashMap::from([(
                "name",
                "locall-identity",
            )]))
            .map_err(|_| unavailable())?
        }
    };
    #[cfg(target_os = "ios")]
    let entry = keyring_core::Entry::new_in_store_with_modifiers(
        &store,
        SERVICE,
        "node",
        &HashMap::from([("access-policy", "after-first-unlock-this-device-only")]),
    )
    .map_err(|_| unavailable())?;
    #[cfg(target_os = "android")]
    let entry =
        keyring_core::Entry::new_in_store(&store, SERVICE, "node").map_err(|_| unavailable())?;
    match entry.get_secret() {
        Ok(bytes) => Ok(Some(bytes.try_into().map_err(|_| unavailable())?)),
        Err(keyring_core::Error::NoEntry) => {
            if locall_core::store::database_path(directory).exists() {
                return Err(unavailable());
            }
            let key: [u8; 32] = rand::random();
            entry.set_secret(&key).map_err(|_| unavailable())?;
            Ok(Some(key))
        }
        Err(_) => Err(unavailable()),
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn load(_directory: &Path) -> Result<Option<[u8; 32]>, HostError> {
    // Host-side code generation and WSL smoke use core's 0600 standard key file.
    Ok(None)
}

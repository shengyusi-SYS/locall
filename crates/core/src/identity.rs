use crate::{CoreError, Result};
use std::{
    io::{Read, Write},
    path::Path,
};

pub fn load_or_create(
    directory: &Path,
    supplied: Option<[u8; 32]>,
    recorded_id: Option<&str>,
) -> Result<iroh::SecretKey> {
    let fail = |message| CoreError::new("IDENTITY_UNAVAILABLE", message);
    let bytes = if let Some(bytes) = supplied {
        bytes
    } else {
        let path = directory.join("identity.key");
        match std::fs::File::open(&path) {
            Ok(mut file) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if file
                        .metadata()
                        .map_err(|_| fail("Could not read identity file metadata"))?
                        .permissions()
                        .mode()
                        & 0o077
                        != 0
                    {
                        return Err(fail(
                            "Only the current user may access the identity file (0600)",
                        ));
                    }
                }
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)
                    .map_err(|_| fail("Could not read the saved device identity"))?;
                bytes
                    .try_into()
                    .map_err(|_| fail("Device identity damaged. Restore the identity file"))?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if recorded_id.is_some() {
                    return Err(fail(
                        "Device identity missing. Restore the identity file or reset the node",
                    ));
                }
                let bytes: [u8; 32] = rand::random();
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options
                    .open(path)
                    .map_err(|_| fail("Could not create the identity file securely"))?;
                file.write_all(&bytes)
                    .and_then(|_| file.sync_all())
                    .map_err(|_| fail("Could not save the device identity"))?;
                bytes
            }
            Err(_) => {
                return Err(fail(
                    "Check the account running Locall and its access to the identity file",
                ));
            }
        }
    };
    let key = iroh::SecretKey::from_bytes(&bytes);
    if recorded_id.is_some_and(|expected| expected != key.public().to_string()) {
        return Err(fail("The device identity does not match local records"));
    }
    Ok(key)
}

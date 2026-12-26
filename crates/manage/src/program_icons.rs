use std::collections::BTreeMap;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub async fn load(executables: Vec<String>) -> BTreeMap<String, String> {
    if executables.is_empty() {
        return BTreeMap::new();
    }
    tokio::task::spawn_blocking(move || {
        use std::{collections::BTreeSet, path::Path};

        let source = platform::IconSource::new();
        executables
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|executable| {
                let (mime, bytes) = source.read(Path::new(&executable))?;
                use base64::{Engine, engine::general_purpose::STANDARD};
                Some((
                    executable,
                    format!("data:{mime};base64,{}", STANDARD.encode(bytes)),
                ))
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub async fn load(_executables: Vec<String>) -> BTreeMap<String, String> {
    BTreeMap::new()
}

#[cfg(target_os = "linux")]
mod platform {
    use freedesktop_desktop_entry::desktop_entries;
    use std::{
        collections::{BTreeMap, BTreeSet},
        env, fs,
        io::Read,
        path::{Path, PathBuf},
    };

    pub struct IconSource {
        icons: BTreeMap<PathBuf, BTreeSet<String>>,
    }

    impl IconSource {
        pub fn new() -> Self {
            let path = env::var_os("PATH").unwrap_or_default();
            let directories: Vec<_> = env::split_paths(&path).collect();
            let mut icons = BTreeMap::<_, BTreeSet<_>>::new();
            let mut app_ids = BTreeSet::new();
            for entry in desktop_entries(&[]) {
                if !app_ids.insert(entry.id().to_owned()) || entry.hidden() {
                    continue;
                }
                let Some((icon, executable)) = entry.icon().zip(
                    entry
                        .parse_exec()
                        .ok()
                        .and_then(|args| args.into_iter().next()),
                ) else {
                    continue;
                };
                let executable = Path::new(&executable);
                let resolved = if executable.is_absolute() {
                    executable.canonicalize().ok()
                } else if executable.components().count() == 1 {
                    directories
                        .iter()
                        .map(|directory| directory.join(executable))
                        .find(|path| path.is_file())
                        .and_then(|path| path.canonicalize().ok())
                } else {
                    None
                };
                if let Some(executable) = resolved {
                    icons.entry(executable).or_default().insert(icon.to_owned());
                }
            }
            Self { icons }
        }

        pub fn read(&self, executable: &Path) -> Option<(&'static str, Vec<u8>)> {
            let icons = self.icons.get(&executable.canonicalize().ok()?)?;
            // Launchers sharing one executable can declare different application icons.
            let icon = icons.first().filter(|_| icons.len() == 1)?;
            let path = Path::new(icon);
            let path = if path.is_absolute() {
                path.to_owned()
            } else {
                freedesktop_icons::lookup(icon).with_size(48).find()?
            };
            let mime = match path.extension()?.to_str()? {
                "png" => "image/png",
                "svg" => "image/svg+xml",
                _ => return None,
            };
            const MAX_ICON_BYTES: u64 = 128 * 1024;
            let metadata = fs::metadata(&path).ok()?;
            if !metadata.is_file() || metadata.len() > MAX_ICON_BYTES {
                return None;
            }
            let mut bytes = Vec::new();
            fs::File::open(path)
                .ok()?
                .take(MAX_ICON_BYTES + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            (!bytes.is_empty() && bytes.len() as u64 <= MAX_ICON_BYTES).then_some((mime, bytes))
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod platform {
    use std::path::Path;

    pub struct IconSource;

    impl IconSource {
        pub fn new() -> Self {
            Self
        }

        pub fn read(&self, executable: &Path) -> Option<(&'static str, Vec<u8>)> {
            let icon = native_icon(executable)?;
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, icon.width, icon.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .ok()?
                .write_image_data(&icon.pixels)
                .ok()?;
            Some(("image/png", bytes))
        }
    }

    #[cfg(target_os = "macos")]
    fn native_icon(executable: &Path) -> Option<file_icon_provider::Icon> {
        let bundle = executable
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))?;
        objc2::rc::autoreleasepool(|_| file_icon_provider::get_file_icon(bundle, 48).ok())
    }

    #[cfg(target_os = "windows")]
    fn native_icon(executable: &Path) -> Option<file_icon_provider::Icon> {
        file_icon_provider::get_file_icon(executable, 48).ok()
    }
}

use std::{fs, io, path::PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;
use dialoguer::Select;
use serde_json::json;

use crate::cli;

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum Preference {
    Auto,
    En,
    #[value(name = "zh-CN", aliases = ["zh", "zh_CN"])]
    Zh,
}

impl Preference {
    pub(super) fn locale(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::En => Some("en"),
            Self::Zh => Some("zh-CN"),
        }
    }

    fn label(self, locale: &str, system: &str) -> String {
        match self.locale() {
            Some(lang) => name(lang).to_owned(),
            None => tr!("language.auto", locale = locale, name = name(system)),
        }
    }
}

fn name(locale: &str) -> &'static str {
    match locale {
        "zh-CN" => "简体中文",
        _ => "English",
    }
}

// A CLI preference belongs to the invoking user, including when managing a remote node.
fn file() -> Result<PathBuf> {
    let dirs = crate::project_dirs().with_context(|| tr!("language.noDirectory"))?;
    Ok(dirs.config_dir().join("cli-language"))
}

pub(super) fn load() -> Result<Preference> {
    let path = file()?;
    match fs::read_to_string(&path) {
        Ok(value) => Ok(Preference::from_str(value.trim(), true).unwrap_or(Preference::Auto)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Preference::Auto),
        Err(err) => Err(err).with_context(|| tr!("language.read", path = path.display())),
    }
}

fn save(preference: Preference) -> Result<()> {
    let path = file()?;
    let result = match preference.locale() {
        Some(lang) => {
            fs::create_dir_all(path.parent().unwrap()).and_then(|()| fs::write(&path, lang))
        }
        None => match fs::remove_file(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        },
    };
    result.with_context(|| tr!("language.save", path = path.display()))
}

fn choose(system: &str) -> Result<Option<Preference>> {
    let current = load()?;
    let options = Preference::value_variants();
    let locale = rust_i18n::locale();
    let selected = Select::new()
        .with_prompt(tr!("language.prompt"))
        .items(options.iter().map(|p| p.label(&locale, system)))
        .default(options.iter().position(|&p| p == current).unwrap_or(0))
        .report(false)
        .interact_opt()?;
    Ok(selected.map(|index| options[index]))
}

pub fn configure(mut choice: Option<Preference>, json: bool) -> Result<()> {
    let system = super::system();
    if choice.is_none() && cli::interactive::available(json) {
        choice = choose(system)?;
        if choice.is_none() {
            return Ok(());
        }
    }
    let preference = match choice {
        Some(value) => {
            save(value)?;
            value
        }
        None => load()?,
    };
    let (effective, source) = super::resolve(|| preference.locale());
    let label = preference.label(effective, system);
    let mut message = if choice.is_some() {
        tr!("language.saved", locale = effective, name = label)
    } else {
        tr!("language.current", locale = effective, name = label)
    };
    if effective != preference.locale().unwrap_or(system) {
        message.push('\n');
        message.push_str(&tr!(
            "language.override",
            locale = effective,
            source = source,
            name = name(effective)
        ));
    }
    cli::show(
        json!({"preference": preference.locale().unwrap_or("auto"), "effective": effective, "source": source}),
        json,
        &[],
        &message,
    )
}

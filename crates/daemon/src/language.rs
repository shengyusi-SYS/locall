use std::{env, ffi::OsString};

use clap::{
    Command, CommandFactory,
    error::{ContextKind as Field, ErrorKind},
};

// Clap, the tray and the table renderer borrow static labels. The display
// language stays fixed while each command runs.
macro_rules! tr {
    ($key:literal) => {{
        static LABEL: std::sync::LazyLock<std::borrow::Cow<'static, str>> =
            std::sync::LazyLock::new(|| rust_i18n::t!($key));
        LABEL.as_ref()
    }};
    ($key:literal, $($args:tt)+) => {
        rust_i18n::t!($key, $($args)+).into_owned()
    };
}

fn supported(value: &str) -> Option<&'static str> {
    match value
        .split(['-', '_', '.'])
        .next()?
        .to_ascii_lowercase()
        .as_str()
    {
        "zh" => Some("zh-CN"),
        "en" | "c" | "posix" => Some("en"),
        _ => None,
    }
}

pub fn parse(value: &str) -> Result<String, &'static str> {
    supported(value).map(str::to_owned).ok_or("en | zh-CN")
}

// Help may exit during parsing, so select its language before building Clap.
fn explicit(args: impl Iterator<Item = OsString>) -> Option<&'static str> {
    let mut args = args.take_while(|arg| arg != "--");
    while let Some(arg) = args.next() {
        if arg == "--lang" {
            return supported(args.next()?.to_str()?);
        }
        if let Some(value) = arg.to_str().and_then(|arg| arg.strip_prefix("--lang=")) {
            return supported(value);
        }
    }
    None
}

mod preference;
pub use preference::{Preference, configure};

pub fn system() -> &'static str {
    sys_locale::get_locales()
        .find_map(|tag| supported(&tag))
        .unwrap_or("en")
}

// The startup path and `lang --json` must agree, even when JSON output itself uses English.
fn resolve(saved: impl FnOnce() -> Option<&'static str>) -> (&'static str, &'static str) {
    if let Some(lang) = explicit(env::args_os().skip(1)) {
        (lang, "--lang")
    } else if let Some(lang) = env::var("LOCALL_LANG").ok().as_deref().and_then(supported) {
        (lang, "LOCALL_LANG")
    } else if let Some(lang) = saved() {
        (lang, "preference")
    } else {
        (system(), "system")
    }
}

pub fn init() {
    let (locale, _) = resolve(|| preference::load().ok()?.locale());
    rust_i18n::set_locale(locale);
}

pub fn command() -> Command {
    let mut command = crate::Cli::command();
    if &*rust_i18n::locale() == "zh-CN" {
        command.build();
        command = localize_help(command);
    }
    command
}

fn localize_help(cmd: Command) -> Command {
    let mut cmd = cmd
        .help_template(tr!("help.template"))
        .subcommand_help_heading(tr!("help.commands"))
        .mut_args(|mut arg| {
            if arg.get_help_heading().is_none() {
                let heading = if arg.is_positional() {
                    tr!("help.arguments")
                } else {
                    tr!("help.options")
                };
                arg = arg.help_heading(heading);
            }
            if !arg.is_hide_possible_values_set() {
                let values = arg.get_possible_values();
                let names: Vec<_> = values
                    .iter()
                    .filter(|v| !v.is_hide_set())
                    .map(|v| v.get_name())
                    .collect();
                if !names.is_empty() {
                    let mut help = arg.get_help().cloned().unwrap_or_default();
                    help.push_str(&tr!("help.choices", values = names.join(", ")));
                    arg = arg.hide_possible_values(true).help(help);
                }
            }
            match arg.get_id().as_str() {
                "help" => arg.help(tr!("help.show")).long_help(tr!("help.show")),
                "version" => arg.help(tr!("help.version")),
                _ => arg,
            }
        });
    if cmd.get_name() == "help" {
        cmd = cmd.about(tr!("help.show"));
    }
    cmd.mut_subcommands(localize_help)
}

// Use Clap's parsed context, including its typo suggestions. Keep Clap's native
// help, version output, exit codes and default diagnostics for unknown errors.
pub fn exit(error: clap::Error) -> ! {
    if &*rust_i18n::locale() == "en" {
        error.exit();
    }
    let get = |field| {
        error
            .get(field)
            .map(ToString::to_string)
            .unwrap_or_default()
    };
    let arg = get(Field::InvalidArg);
    let value = get(Field::InvalidValue);
    let reason = match error.kind() {
        ErrorKind::InvalidSubcommand => tr!("parse.command", name = get(Field::InvalidSubcommand)),
        ErrorKind::UnknownArgument => tr!("parse.unknown", arg = arg),
        ErrorKind::MissingRequiredArgument => tr!("parse.missing", arg = arg),
        ErrorKind::ArgumentConflict if arg == get(Field::PriorArg) => {
            tr!("parse.duplicate", arg = arg)
        }
        ErrorKind::ArgumentConflict => {
            tr!("parse.conflict", arg = arg, prior = get(Field::PriorArg))
        }
        ErrorKind::InvalidValue if value.is_empty() => tr!("parse.empty", arg = arg),
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            tr!("parse.value", arg = arg, value = value)
        }
        _ => error.exit(),
    };
    eprintln!("{reason}");
    if let Some(suggestion) = [
        Field::SuggestedArg,
        Field::SuggestedSubcommand,
        Field::SuggestedValue,
    ]
    .into_iter()
    .find_map(|kind| error.get(kind))
    {
        eprintln!("{}", tr!("parse.suggestion", value = suggestion));
    } else if let Some(values) = error.get(Field::ValidValue) {
        eprintln!("{}", tr!("parse.choices", values = values));
    }
    if let Some(usage) = error.get(Field::Usage) {
        let usage = usage.to_string();
        eprintln!(
            "\n{}: {}",
            tr!("help.usage"),
            usage.strip_prefix("Usage: ").unwrap_or(&usage)
        );
    }
    eprintln!("{}", tr!("parse.hint"));
    std::process::exit(error.exit_code())
}

/// API and peer errors use English message IDs. Only translate the fixed text,
/// leaving any channel name, service list or OS error after it untouched.
pub fn message(original: &str) -> String {
    let text = original.split_once(": ").map_or(original, |(text, _)| text);
    let mut result = lookup("messages", text);
    result.push_str(&original[text.len()..]);
    result
}

pub fn channel(sunshine: bool, name: &str) -> String {
    if sunshine {
        lookup("sunshine", name)
    } else {
        name.to_owned()
    }
}

fn lookup(namespace: &str, text: &str) -> String {
    translation(namespace, text).unwrap_or_else(|| text.to_owned())
}

pub(crate) fn translation(namespace: &str, text: &str) -> Option<String> {
    let key = format!("{namespace}.{text}");
    let translated = rust_i18n::t!(key.as_str());
    (translated != key).then(|| translated.into_owned())
}

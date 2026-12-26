use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use clap::Args;
use dialoguer::console::Term;
use qrcode::QrCode;
use serde_json::Value;

use super::{interactive, show};

#[derive(Args, Default)]
pub(crate) struct Output {
    #[arg(long, help = tr!("help.lanInvite"))]
    pub lan: bool,
    #[arg(long, help = tr!("help.qr"), conflicts_with = "json")]
    pub qr: bool,
    #[arg(long, help = tr!("help.qrFile"), value_name = "PNG", conflicts_with_all = ["qr", "json"])]
    pub qr_file: Option<PathBuf>,
}

impl Output {
    pub(super) fn print(&self, result: Value, json_output: bool, next: &str) -> Result<()> {
        let mut terminal_qr = None;
        if self.qr || self.qr_file.is_some() {
            let text = result["text"].as_str().context(tr!("pair.noLink"))?;
            let code = QrCode::new(text).context(tr!("pair.qrFailed"))?;
            if let Some(path) = &self.qr_file {
                if path.as_os_str() == "-" {
                    return write_png(&code, io::stdout().lock());
                }
                save_png(&code, path)
                    .with_context(|| tr!("pair.saveFailed", path = path.display()))?;
                eprintln!("{}", tr!("pair.saved", path = path.display()));
            } else if let Some(module_width) = terminal_module_width(&code) {
                terminal_qr = Some((code, module_width));
            } else {
                eprintln!("{}", tr!("pair.terminal"));
            }
        }
        show(result, json_output, &["text"], "")?;
        if interactive::available(json_output) {
            eprintln!(
                "{}",
                if terminal_qr.is_some() {
                    tr!("pair.scan")
                } else {
                    tr!("pair.send")
                }
            );
            eprintln!("{next}");
        }
        if let Some((code, module_width)) = terminal_qr {
            write_terminal(&code, module_width, io::stdout().lock())?;
        }
        Ok(())
    }
}

fn terminal_module_width(code: &QrCode) -> Option<u32> {
    // Reserve the four-module quiet zone on both sides and a row for the prompt.
    let side = code.width() + 8;
    let Some((rows, columns)) = Term::stdout().size_checked() else {
        return Some(2);
    };
    (usize::from(rows) > side && usize::from(columns) > side).then(|| {
        if usize::from(columns) > side * 2 {
            2
        } else {
            1
        }
    })
}

fn write_terminal(code: &QrCode, module_width: u32, mut output: impl Write) -> io::Result<()> {
    let graphic = code
        .render::<&str>()
        .dark_color("\x1b[40m ")
        .light_color("\x1b[107m ")
        .module_dimensions(module_width, 1)
        .build();
    for row in graphic.lines() {
        writeln!(output, "{row}\x1b[0m")?;
    }
    Ok(())
}

fn save_png(code: &QrCode, path: &Path) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    write_png(code, options.open(path)?)
}

fn write_png(code: &QrCode, output: impl Write) -> Result<()> {
    let raster = code
        .render::<char>()
        .dark_color('0')
        .light_color('1')
        .module_dimensions(8, 8)
        .build();
    let width = raster.lines().next().unwrap_or_default().len() as u32;
    let pixels: Vec<_> = raster
        .lines()
        .flat_map(str::bytes)
        .map(|pixel| if pixel == b'0' { 0 } else { 255 })
        .collect();

    let mut encoder = png::Encoder::new(output, width, width);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&pixels)?;
    writer.finish()?;
    Ok(())
}

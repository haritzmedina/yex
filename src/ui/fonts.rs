//! Fuentes del sistema cargadas una sola vez al arrancar.
//!
//! La lectura se hace antes de iniciar el bucle de la interfaz; durante el uso
//! normal no se toca el disco para tipografía.

use std::fs;
use std::path::Path;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

pub(crate) struct SystemFonts {
    pub(crate) ui: Option<Vec<u8>>,
    pub(crate) mono: Option<Vec<u8>>,
}

pub(crate) fn load_system_fonts() -> SystemFonts {
    SystemFonts {
        ui: read_first(&[
            r"C:\Windows\Fonts\SegUIVar.ttf",
            r"C:\Windows\Fonts\segoeui.ttf",
        ]),
        mono: read_first(&[
            r"C:\Windows\Fonts\CascadiaMono.ttf",
            r"C:\Windows\Fonts\consola.ttf",
        ]),
    }
}

fn read_first(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|path| fs::read(Path::new(path)).ok())
}

pub(crate) fn install(ctx: &egui::Context, fonts: SystemFonts) {
    let mut definitions = FontDefinitions::default();

    if let Some(bytes) = fonts.ui {
        definitions
            .font_data
            .insert("yex-ui".to_owned(), FontData::from_owned(bytes).into());
        definitions
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "yex-ui".to_owned());
    }

    if let Some(bytes) = fonts.mono {
        definitions
            .font_data
            .insert("yex-mono".to_owned(), FontData::from_owned(bytes).into());
        definitions
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "yex-mono".to_owned());
    }

    ctx.set_fonts(definitions);
}

//! Asociación reversible de hexplorer como explorador de carpetas del usuario.

use std::path::Path;

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

const COMMAND_KEY: &str = r"Software\Classes\Folder\shell\open\command";
const DELEGATE_EXECUTE: &str = "DelegateExecute";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExplorerDefaultStatus {
    Hexplorer,
    Other,
    Missing,
}

pub fn status() -> ExplorerDefaultStatus {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey_with_flags(COMMAND_KEY, KEY_READ) else {
        return ExplorerDefaultStatus::Missing;
    };
    let current: String = key.get_value("").unwrap_or_default();
    if is_hexplorer_command(&current) {
        ExplorerDefaultStatus::Hexplorer
    } else if current.trim().is_empty() {
        ExplorerDefaultStatus::Missing
    } else {
        ExplorerDefaultStatus::Other
    }
}

/// Registra `"hexplorer.exe" "%1"` en HKCU y añade `DelegateExecute` vacío.
pub fn enable() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|err| format!("No se pudo localizar el ejecutable de hexplorer: {err}"))?;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey(COMMAND_KEY)
        .map_err(|err| format!("No se pudo crear la clave del explorador: {err}"))?;
    key.set_value("", &format_command(&exe))
        .map_err(|err| format!("No se pudo registrar el comando de hexplorer: {err}"))?;
    key.set_value(DELEGATE_EXECUTE, &"")
        .map_err(|err| format!("No se pudo añadir DelegateExecute: {err}"))?;
    Ok(())
}

/// Elimina la clave HKCU creada por hexplorer para volver al explorador de Windows.
pub fn restore() -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey_with_flags(COMMAND_KEY, KEY_READ) else {
        return Ok(());
    };
    let current: String = key.get_value("").unwrap_or_default();
    drop(key);

    if !is_hexplorer_command(&current) {
        return Err(
            "La asociación actual de carpetas no pertenece a hexplorer; no se ha modificado."
                .to_owned(),
        );
    }

    hkcu.delete_subkey_all(COMMAND_KEY)
        .map_err(|err| format!("No se pudo restaurar el Explorador de Windows: {err}"))
}

fn format_command(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

fn is_hexplorer_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    lower.contains("hexplorer.exe") && lower.contains("\"%1\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_detection_accepts_hexplorer_commands() {
        assert!(is_hexplorer_command(
            r#""C:\Apps\hexplorer\hexplorer.exe" "%1""#
        ));
        assert!(!is_hexplorer_command(r#""C:\Windows\explorer.exe" "%1""#));
        assert!(!is_hexplorer_command("hexplorer.exe"));
    }

    #[test]
    fn command_format_quotes_executable_and_placeholder() {
        assert_eq!(
            format_command(Path::new(r"C:\Apps\hexplorer.exe")),
            r#""C:\Apps\hexplorer.exe" "%1""#
        );
    }
}

//! Modo headless para automatización: `yex ls`, `yex search` y `yex info`.

use std::ffi::{OsStr, OsString};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;

use crate::fs_ops::{self, EntryInfo, PropertiesData, VisibilityOptions};
use crate::network;
use crate::search::{self, SearchOutcome};
use crate::util::format_size;

#[derive(Debug, PartialEq, Eq)]
pub enum Launch {
    Gui {
        initial_path: Option<PathBuf>,
        initial_select: Option<PathBuf>,
    },
    Headless(HeadlessCommand),
}

#[derive(Debug, PartialEq, Eq)]
pub enum HeadlessCommand {
    Ls(LsArgs),
    Search(SearchArgs),
    Info(InfoArgs),
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Size,
    Date,
}

#[derive(Debug, PartialEq, Eq)]
pub struct LsArgs {
    pub path: PathBuf,
    pub json: bool,
    pub hidden: bool,
    pub sort: SortKey,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SearchArgs {
    pub root: PathBuf,
    pub pattern: String,
    pub json: bool,
    pub max_results: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct InfoArgs {
    pub path: PathBuf,
    pub json: bool,
}

pub fn parse<I>(args: I) -> Result<Launch, String>
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<OsString> = args.into_iter().collect();
    let Some(first) = args.first() else {
        return Ok(Launch::Gui {
            initial_path: None,
            initial_select: None,
        });
    };
    let first = first.to_string_lossy();
    let command = first.to_ascii_lowercase();

    match command.as_str() {
        "ls" => parse_ls(&args[1..]).map(|args| Launch::Headless(HeadlessCommand::Ls(args))),
        "search" => {
            parse_search(&args[1..]).map(|args| Launch::Headless(HeadlessCommand::Search(args)))
        }
        "info" => parse_info(&args[1..]).map(|args| Launch::Headless(HeadlessCommand::Info(args))),
        "open" => parse_open(&args[1..]),
        "-h" | "--help" | "help" => Ok(Launch::Headless(HeadlessCommand::Help)),
        _ => {
            let (initial_path, initial_select) = gui_target_from_arg(&first).unwrap_or_default();
            Ok(Launch::Gui {
                initial_path,
                initial_select,
            })
        }
    }
}

fn parse_ls(args: &[OsString]) -> Result<LsArgs, String> {
    let mut path: Option<PathBuf> = None;
    let mut json = false;
    let mut hidden = false;
    let mut sort = SortKey::Name;
    let mut index = 0;

    while index < args.len() {
        let text = args[index].to_string_lossy();
        match text.as_ref() {
            "--json" => json = true,
            "--hidden" => hidden = true,
            "--sort" => {
                let value = next_value(args, &mut index, "--sort")?;
                sort = parse_sort(&value.to_string_lossy())?;
            }
            value if value.starts_with("--sort=") => {
                sort = parse_sort(&value["--sort=".len()..])?;
            }
            value if value.starts_with("--") => {
                return Err(format!("Opción desconocida para ls: «{value}»."));
            }
            _ => set_path(&mut path, args[index].clone(), "ls")?,
        }
        index += 1;
    }

    Ok(LsArgs {
        path: path.unwrap_or_else(|| PathBuf::from(".")),
        json,
        hidden,
        sort,
    })
}

fn parse_search(args: &[OsString]) -> Result<SearchArgs, String> {
    let mut root: Option<PathBuf> = None;
    let mut pattern: Option<String> = None;
    let mut json = false;
    let mut max_results = search::result_limit();
    let mut index = 0;

    while index < args.len() {
        let text = args[index].to_string_lossy();
        match text.as_ref() {
            "--json" => json = true,
            "--max-results" => {
                let value = next_value(args, &mut index, "--max-results")?;
                max_results = parse_max_results(&value.to_string_lossy())?;
            }
            value if value.starts_with("--max-results=") => {
                max_results = parse_max_results(&value["--max-results=".len()..])?;
            }
            value if value.starts_with("--") => {
                return Err(format!("Opción desconocida para search: «{value}»."));
            }
            _ if root.is_none() => root = Some(resolve_cli_path(&args[index])),
            _ if pattern.is_none() => pattern = Some(args[index].to_string_lossy().into_owned()),
            _ => return Err("search solo admite una carpeta y un patrón.".to_owned()),
        }
        index += 1;
    }

    let root = root.ok_or_else(|| "search necesita una carpeta de inicio.".to_owned())?;
    let pattern = pattern.ok_or_else(|| "search necesita un patrón de búsqueda.".to_owned())?;
    if pattern.trim().is_empty() {
        return Err("El patrón de búsqueda no puede estar vacío.".to_owned());
    }

    Ok(SearchArgs {
        root,
        pattern,
        json,
        max_results,
    })
}

fn parse_info(args: &[OsString]) -> Result<InfoArgs, String> {
    let mut path: Option<PathBuf> = None;
    let mut json = false;

    for arg in args {
        let text = arg.to_string_lossy();
        if text == "--json" {
            json = true;
        } else if text.starts_with("--") {
            return Err(format!("Opción desconocida para info: «{text}»."));
        } else {
            set_path(&mut path, arg.clone(), "info")?;
        }
    }

    let path = path.ok_or_else(|| "info necesita una ruta.".to_owned())?;
    Ok(InfoArgs { path, json })
}

fn parse_open(args: &[OsString]) -> Result<Launch, String> {
    let mut target: Option<OsString> = None;
    let mut select: Option<OsString> = None;
    let mut index = 0;

    while index < args.len() {
        let text = args[index].to_string_lossy();
        match text.as_ref() {
            "--select" => {
                select = Some(next_value(args, &mut index, "--select")?);
            }
            value if value.starts_with("--select=") => {
                select = Some(OsString::from(&value["--select=".len()..]));
            }
            value if value.starts_with("--") => {
                return Err(format!("Opción desconocida para open: «{value}»."));
            }
            _ => {
                if target.is_some() {
                    return Err("open solo admite una ruta.".to_owned());
                }
                target = Some(args[index].clone());
            }
        }
        index += 1;
    }

    let target = target.ok_or_else(|| "open necesita una ruta.".to_owned())?;
    let target_text = target.to_string_lossy();
    let target_path = resolve_cli_path(&target);

    if let Some(select) = select {
        let select_path = resolve_cli_path(&select);
        let directory = if target_path.is_dir() {
            target_path
        } else {
            target_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or(target_path)
        };
        return Ok(Launch::Gui {
            initial_path: Some(directory),
            initial_select: Some(select_path),
        });
    }

    let (initial_path, initial_select) =
        gui_target_from_arg(&target_text).unwrap_or((Some(target_path), None));
    Ok(Launch::Gui {
        initial_path,
        initial_select,
    })
}

fn next_value(args: &[OsString], index: &mut usize, option: &str) -> Result<OsString, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("{option} necesita un valor."))
}

fn parse_sort(value: &str) -> Result<SortKey, String> {
    match value.to_ascii_lowercase().as_str() {
        "name" | "nombre" => Ok(SortKey::Name),
        "size" | "tamano" | "tamaño" => Ok(SortKey::Size),
        "date" | "fecha" | "modified" => Ok(SortKey::Date),
        _ => Err(format!("Orden no válido «{value}»; usa name, size o date.")),
    }
}

fn parse_max_results(value: &str) -> Result<usize, String> {
    let parsed = value
        .parse::<usize>()
        .map_err(|_| format!("--max-results no es un número válido: «{value}»."))?;
    if parsed == 0 {
        return Err("--max-results debe ser mayor que cero.".to_owned());
    }
    Ok(parsed)
}

fn set_path(path: &mut Option<PathBuf>, value: OsString, command: &str) -> Result<(), String> {
    if path.is_some() {
        return Err(format!("{command} solo admite una ruta."));
    }
    *path = Some(resolve_cli_path(&value));
    Ok(())
}

/// Normaliza raíces de unidad truncadas por el escapado Win32 de `"%1"` / `"%V"`
/// (p. ej. `"C:\"` recibido como `C:"` → `C:` → `C:\`).
fn normalize_drive_root_arg(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if matches!(trimmed.as_bytes(), [drive, b':'] if drive.is_ascii_alphabetic()) {
        format!("{trimmed}\\")
    } else {
        trimmed.to_owned()
    }
}

fn resolve_cli_path(value: &OsStr) -> PathBuf {
    let text = value.to_string_lossy();
    let cleaned = normalize_drive_root_arg(&text);
    let normalized = network::normalize_path_input(&cleaned);
    let path = PathBuf::from(&normalized);
    if path.is_absolute() || network::is_unc_path(&path) {
        path
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    }
}

/// Interpreta una ruta, una URL `smb://` o el formato de Explorer `/select,<ruta>`.
fn gui_target_from_arg(argument: &str) -> Option<(Option<PathBuf>, Option<PathBuf>)> {
    let raw = argument.trim();
    if raw.is_empty() || raw.starts_with("--") {
        return None;
    }

    let mut select = false;
    let target = if let Some((prefix, rest)) = raw.split_once(',')
        && prefix.trim().eq_ignore_ascii_case("/select")
    {
        select = true;
        normalize_drive_root_arg(rest)
    } else {
        normalize_drive_root_arg(raw)
    };
    if target.is_empty() {
        return None;
    }

    let normalized = network::normalize_path_input(&target);
    if normalized.is_empty() {
        return None;
    }
    let target = PathBuf::from(&normalized);
    let is_unc = network::is_unc_path(&target);
    let target = if is_unc || target.is_absolute() {
        target
    } else {
        std::env::current_dir().ok()?.join(target)
    };

    if select || target.is_file() {
        let parent = target.parent()?;
        if parent.is_dir() {
            return Some((Some(parent.to_path_buf()), Some(target)));
        }
        return None;
    }

    if is_unc || target.is_dir() {
        Some((Some(target), None))
    } else {
        None
    }
}

pub fn prepare_console() {
    #[cfg(all(windows, not(debug_assertions)))]
    {
        use windows_sys::Win32::System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
        };

        let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if handle.is_null() || handle as isize == -1 {
            unsafe {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}

pub fn run(command: HeadlessCommand) -> Result<(), String> {
    match command {
        HeadlessCommand::Ls(args) => run_ls(args),
        HeadlessCommand::Search(args) => run_search(args),
        HeadlessCommand::Info(args) => run_info(args),
        HeadlessCommand::Help => {
            print_help();
            Ok(())
        }
    }
}

fn run_ls(args: LsArgs) -> Result<(), String> {
    let visibility = VisibilityOptions {
        show_hidden: args.hidden,
        show_system: args.hidden,
    };
    let mut entries =
        fs_ops::read_directory_blocking(&args.path, visibility).map_err(|error| error.message)?;
    sort_entries(&mut entries, args.sort);

    if args.json {
        let output = LsOutput::new(&args.path, &entries);
        print_json(&output)?;
    } else {
        let stdout = io::stdout();
        let mut out = BufWriter::with_capacity(64 * 1024, stdout.lock());
        for entry in &entries {
            let kind = if entry.is_dir { "d" } else { "-" };
            writeln!(
                out,
                "{kind} {:>10} {} {}",
                format_size(entry.size),
                format_listing_time(entry.modified),
                entry.name
            )
            .map_err(|err| format!("No se pudo escribir la salida: {err}"))?;
        }
        out.flush()
            .map_err(|err| format!("No se pudo vaciar la salida: {err}"))?;
    }
    Ok(())
}

fn run_search(args: SearchArgs) -> Result<(), String> {
    let outcome = search::search_blocking(
        &args.root,
        &args.pattern,
        VisibilityOptions::default(),
        args.max_results,
    )?;

    if args.json {
        let output = SearchOutput::new(&args.root, &args.pattern, &outcome);
        print_json(&output)?;
    } else {
        let stdout = io::stdout();
        let mut out = BufWriter::with_capacity(64 * 1024, stdout.lock());
        for entry in &outcome.entries {
            writeln!(out, "{}", entry.path.display())
                .map_err(|err| format!("No se pudo escribir la salida: {err}"))?;
        }
        out.flush()
            .map_err(|err| format!("No se pudo vaciar la salida: {err}"))?;
    }
    Ok(())
}

fn run_info(args: InfoArgs) -> Result<(), String> {
    let data = fs_ops::load_properties_blocking(&args.path)?;
    let volume = fs_ops::volume_kind(&args.path);

    if args.json {
        let output = InfoOutput::new(&data, volume);
        print_json(&output)?;
    } else {
        let kind = if data.is_dir { "Carpeta" } else { "Archivo" };
        let volume_label = if volume == "network" {
            "unidad de red"
        } else {
            "unidad local"
        };
        println!("Ruta: {}", data.path.display());
        println!("Tipo: {kind} ({volume_label})");
        println!("Tamaño: {}", format_size(data.size));
        println!("Creado: {}", format_optional_time(data.created));
        println!("Modificado: {}", format_optional_time(data.modified));
        println!("Accedido: {}", format_optional_time(data.accessed));
        println!(
            "Atributos: solo lectura: {}, oculto: {}, sistema: {}",
            data.readonly, data.hidden, data.system
        );
        if data.is_dir {
            println!(
                "Contenido: {} archivos, {} carpetas",
                data.files, data.folders
            );
        }
        if let Some(disk) = data.disk {
            println!(
                "Disco: {} libres de {}",
                format_size(disk.available),
                format_size(disk.total)
            );
        }
    }
    Ok(())
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let stdout = io::stdout();
    let mut out = BufWriter::with_capacity(64 * 1024, stdout.lock());
    serde_json::to_writer(&mut out, value).map_err(|err| format!("JSON no válido: {err}"))?;
    out.write_all(b"\n")
        .and_then(|()| out.flush())
        .map_err(|err| format!("No se pudo escribir el JSON: {err}"))?;
    Ok(())
}

fn print_help() {
    println!(
        "yex {} — explorador de archivos y utilidades de automatización\n\
         \n\
         USO:\n\
           yex [ruta]                          Abre la interfaz gráfica\n\
           yex open <ruta> [--select <archivo>]\n\
           yex ls <ruta> [--json] [--hidden] [--sort name|size|date]\n\
           yex search <ruta> <patrón> [--json] [--max-results N]\n\
           yex info <ruta> [--json]\n",
        env!("CARGO_PKG_VERSION")
    );
}

fn sort_entries(entries: &mut [EntryInfo], sort: SortKey) {
    match sort {
        SortKey::Name => entries.sort_unstable_by(|left, right| {
            right
                .is_dir
                .cmp(&left.is_dir)
                .then_with(|| left.name_lower.cmp(&right.name_lower))
        }),
        SortKey::Size => entries.sort_unstable_by(|left, right| {
            right
                .is_dir
                .cmp(&left.is_dir)
                .then_with(|| left.size.cmp(&right.size))
                .then_with(|| left.name_lower.cmp(&right.name_lower))
        }),
        SortKey::Date => entries.sort_unstable_by(|left, right| {
            right
                .modified
                .cmp(&left.modified)
                .then_with(|| left.name_lower.cmp(&right.name_lower))
        }),
    }
}

fn format_listing_time(value: Option<SystemTime>) -> String {
    value
        .map(|time| {
            DateTime::<chrono::Local>::from(time)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}

fn format_optional_time(value: Option<SystemTime>) -> String {
    value
        .map(|time| {
            DateTime::<chrono::Local>::from(time)
                .format("%d/%m/%Y %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}

fn json_time(value: Option<SystemTime>) -> Option<String> {
    value.map(|time| DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Secs, true))
}

#[derive(Serialize)]
struct LsOutput<'a> {
    path: String,
    count: usize,
    entries: Vec<JsonEntry<'a>>,
}

impl<'a> LsOutput<'a> {
    fn new(path: &Path, entries: &'a [EntryInfo]) -> Self {
        Self {
            path: path.display().to_string(),
            count: entries.len(),
            entries: entries.iter().map(JsonEntry::from_entry).collect(),
        }
    }
}

#[derive(Serialize)]
struct SearchOutput<'a> {
    root: String,
    pattern: &'a str,
    count: usize,
    truncated: bool,
    errors: usize,
    entries: Vec<JsonEntry<'a>>,
}

impl<'a> SearchOutput<'a> {
    fn new(root: &Path, pattern: &'a str, outcome: &'a SearchOutcome) -> Self {
        Self {
            root: root.display().to_string(),
            pattern,
            count: outcome.entries.len(),
            truncated: outcome.truncated,
            errors: outcome.errors,
            entries: outcome.entries.iter().map(JsonEntry::from_entry).collect(),
        }
    }
}

#[derive(Serialize)]
struct InfoOutput {
    path: String,
    name: String,
    kind: &'static str,
    volume: &'static str,
    size: u64,
    created: Option<String>,
    modified: Option<String>,
    accessed: Option<String>,
    readonly: bool,
    hidden: bool,
    system: bool,
    files: usize,
    folders: usize,
    disk: Option<JsonDisk>,
}

impl InfoOutput {
    fn new(data: &PropertiesData, volume: &'static str) -> Self {
        Self {
            path: data.path.display().to_string(),
            name: data
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| data.path.display().to_string()),
            kind: if data.is_dir { "directory" } else { "file" },
            volume,
            size: data.size,
            created: json_time(data.created),
            modified: json_time(data.modified),
            accessed: json_time(data.accessed),
            readonly: data.readonly,
            hidden: data.hidden,
            system: data.system,
            files: data.files,
            folders: data.folders,
            disk: data.disk.map(|disk| JsonDisk {
                total: disk.total,
                available: disk.available,
            }),
        }
    }
}

#[derive(Serialize)]
struct JsonDisk {
    total: u64,
    available: u64,
}

#[derive(Serialize)]
struct JsonEntry<'a> {
    name: &'a str,
    path: String,
    kind: &'static str,
    size: u64,
    modified: Option<String>,
    created: Option<String>,
    relative_location: Option<&'a str>,
}

impl<'a> JsonEntry<'a> {
    fn from_entry(entry: &'a EntryInfo) -> Self {
        Self {
            name: entry.name.as_str(),
            path: entry.path.display().to_string(),
            kind: if entry.is_dir { "directory" } else { "file" },
            size: entry.size,
            modified: json_time(entry.modified),
            created: json_time(entry.created),
            relative_location: entry.relative_location.as_deref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os_args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_ls_options_and_defaults() {
        let launch = parse(os_args(&[
            "ls", ".", "--json", "--hidden", "--sort", "size",
        ]))
        .expect("argumentos válidos");
        let Launch::Headless(HeadlessCommand::Ls(args)) = launch else {
            panic!("se esperaba ls");
        };
        assert!(args.json);
        assert!(args.hidden);
        assert_eq!(args.sort, SortKey::Size);
        assert!(args.path.is_absolute());

        let launch = parse(os_args(&["ls"])).expect("ls sin ruta");
        let Launch::Headless(HeadlessCommand::Ls(args)) = launch else {
            panic!("se esperaba ls");
        };
        assert_eq!(args.sort, SortKey::Name);
        assert!(!args.json);
    }

    #[test]
    fn parses_search_and_info_options() {
        let launch = parse(os_args(&[
            "search",
            ".",
            "*.txt",
            "--json",
            "--max-results",
            "25",
        ]))
        .expect("argumentos válidos");
        let Launch::Headless(HeadlessCommand::Search(args)) = launch else {
            panic!("se esperaba search");
        };
        assert_eq!(args.pattern, "*.txt");
        assert_eq!(args.max_results, 25);
        assert!(args.json);

        let launch = parse(os_args(&["info", "C:\\", "--json"])).expect("info válido");
        let Launch::Headless(HeadlessCommand::Info(args)) = launch else {
            panic!("se esperaba info");
        };
        assert!(args.json);
        assert_eq!(args.path, PathBuf::from("C:\\"));
    }

    #[test]
    fn rejects_invalid_options() {
        assert!(parse(os_args(&["ls", "--sort", "color"])).is_err());
        assert!(parse(os_args(&["search", "."])).is_err());
        assert!(parse(os_args(&["search", ".", "x", "--max-results", "0"])).is_err());
        assert!(parse(os_args(&["info"])).is_err());
    }

    #[test]
    fn parses_open_and_legacy_gui_arguments() {
        let launch = parse(os_args(&["open", ".", "--select", "notas.txt"])).expect("open válido");
        let Launch::Gui {
            initial_path,
            initial_select,
        } = launch
        else {
            panic!("se esperaba la GUI");
        };
        assert!(initial_path.is_some());
        assert!(initial_select.is_some_and(|path| path.ends_with("notas.txt")));

        let launch =
            parse(os_args(&[r"/select,C:\Windows\notepad.exe"])).expect("select de Explorer");
        let Launch::Gui {
            initial_path,
            initial_select,
        } = launch
        else {
            panic!("se esperaba la GUI");
        };
        assert!(initial_path.is_some());
        assert!(initial_select.is_some());
    }

    #[test]
    fn normalizes_explorer_quoted_drive_roots_and_folders_with_spaces() {
        assert_eq!(normalize_drive_root_arg(r#"C:""#), r"C:\");
        assert_eq!(normalize_drive_root_arg("C:"), r"C:\");
        assert_eq!(normalize_drive_root_arg(r"C:\"), r"C:\");
        assert_eq!(
            normalize_drive_root_arg(r#""E:\Carpeta con espacios""#),
            r"E:\Carpeta con espacios"
        );

        // Simula `"yex.exe" "%1"` cuando Explorer expande `%1` a `C:\` → argv `C:"`.
        let launch = parse(os_args(&[r#"C:""#])).expect("raíz de unidad desde Explorer");
        let Launch::Gui {
            initial_path,
            initial_select,
        } = launch
        else {
            panic!("se esperaba la GUI");
        };
        assert_eq!(initial_path, Some(PathBuf::from(r"C:\")));
        assert_eq!(initial_select, None);
    }

    #[test]
    fn ls_and_search_json_include_entries() {
        let entry = EntryInfo {
            name: "carpeta".to_owned(),
            name_lower: "carpeta".to_owned(),
            path: PathBuf::from(r"C:\demo\carpeta"),
            is_dir: true,
            size: 0,
            created: None,
            modified: None,
            is_mpeg_ts: false,
            relative_location: Some("demo".to_owned()),
        };
        let outcome = SearchOutcome {
            entries: vec![entry.clone()],
            truncated: true,
            errors: 2,
        };

        let ls = serde_json::to_value(LsOutput::new(Path::new(r"C:\demo"), &[entry]))
            .expect("json de ls");
        assert_eq!(ls["count"], 1);
        assert_eq!(ls["entries"][0]["name"], "carpeta");
        assert_eq!(ls["entries"][0]["kind"], "directory");

        let search =
            serde_json::to_value(SearchOutput::new(Path::new(r"C:\demo"), "car*", &outcome))
                .expect("json de search");
        assert_eq!(search["truncated"], true);
        assert_eq!(search["errors"], 2);
        assert_eq!(search["entries"][0]["relative_location"], "demo");
    }

    #[test]
    fn info_json_includes_volume_and_disk() {
        let data = PropertiesData {
            path: PathBuf::from(r"C:\Windows"),
            is_dir: true,
            size: 123,
            created: None,
            modified: None,
            accessed: None,
            readonly: false,
            hidden: true,
            system: false,
            files: 4,
            folders: 2,
            disk: Some(fs_ops::DiskUsage {
                total: 1000,
                available: 600,
            }),
        };
        let value = serde_json::to_value(InfoOutput::new(&data, "local")).expect("json de info");
        assert_eq!(value["kind"], "directory");
        assert_eq!(value["volume"], "local");
        assert_eq!(value["files"], 4);
        assert_eq!(value["disk"]["available"], 600);
        assert_eq!(value["hidden"], true);
    }
}

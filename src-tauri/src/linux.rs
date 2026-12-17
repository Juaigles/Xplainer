//! What Linux does differently from Windows, apart from the window's context (`screen_context`).

use gtk::prelude::*;
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

/// Wayland lets no app register a global shortcut or read the selection in the background.
pub fn is_wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland")
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// The PRIMARY selection: the last text selected with the mouse, with no Ctrl+C to fake. On X11
/// it is always readable; on Wayland only where the desktop has the data-control protocol (KDE,
/// Sway...), not on GNOME. It may be an older selection: `current_selection` checks it.
pub fn primary_selection() -> Option<String> {
    use arboard::{GetExtLinux, LinuxClipboardKind};
    arboard::Clipboard::new().ok()?.get().clipboard(LinuxClipboardKind::Primary).text().ok()
}

/// What the app says is selected, read through the accessibility bus.
#[derive(Debug, PartialEq)]
pub enum Selected {
    Text(String),
    /// The app has a text object and says nothing in it is selected.
    Nothing,
    /// The app published no text object (or is not on the bus): it cannot say.
    Unknown,
}

/// What to explain. The accessibility bus knows what is selected right now, but on a web page it
/// may give only the part inside one paragraph; PRIMARY has it all but may be a selection the user
/// has since cleared (a token selected in a terminal an hour ago). PRIMARY wins when it contains
/// what the bus saw, and alone only when the app cannot tell the bus anything.
pub fn current_selection(seen: Selected, primary: Option<String>) -> String {
    // Apps and PRIMARY may break lines and space words differently.
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    match (seen, primary) {
        (Selected::Text(seen), Some(primary)) if words(&primary).contains(&words(&seen)) => primary,
        (Selected::Text(seen), _) => seen,
        (Selected::Nothing, _) => String::new(),
        (Selected::Unknown, primary) => primary.unwrap_or_default(),
    }
}

/// Apps opened from the desktop get a short PATH, without what the shell adds in ~/.bashrc or
/// ~/.profile (nvm, Volta, ~/.local/bin...): `claude` and `codex` would not be found. Take the PATH
/// that the user's own shell has in a terminal.
pub fn use_login_path() {
    const MARK: &str = "__XPLAINER_PATH__";
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut command = Command::new(shell);
    // Marks on both sides: the startup files may print before it, and ~/.bash_logout after.
    command.args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")]);
    // A shell whose startup files hang must not stop the app from opening.
    let Some(output) = crate::status_output(command, Duration::from_secs(3)) else { return };
    let printed = String::from_utf8_lossy(&output.stdout);
    let Some((path, _)) = printed.rsplit_once(MARK) else { return };
    let Some((_, path)) = path.rsplit_once(MARK) else { return };
    let path = path.trim();
    if !path.is_empty() {
        // Safe: called first thing in `run`, before any other thread exists.
        unsafe { std::env::set_var("PATH", path) };
    }
}

pub fn total_memory_gb() -> u64 {
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kib = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|value| value.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
        .unwrap_or(0);
    kib / (1024 * 1024)
}

/// The name the single-instance plugin holds on the session bus: the app's identifier plus
/// ".SingleInstance".
pub const SINGLE_INSTANCE_NAME: &str = "com.kiook.xplainer.SingleInstance";

/// Whether another copy of Xplainer is running. One quick call to the session bus.
pub fn already_running() -> bool {
    let Ok(session) = zbus::blocking::Connection::session() else { return false };
    let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(&session) else { return false };
    let Ok(name) = zbus::names::BusName::try_from(SINGLE_INSTANCE_NAME) else { return false };
    dbus.name_has_owner(name).unwrap_or(false)
}

/// Where `program` is on the PATH, looked up as the shell does (no `which`, which minimal
/// systems may lack).
pub fn find_program(program: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|folder| folder.join(program))
        .find(|file| fs::metadata(file).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0))
}

/// The `ollama` program, which its Linux installer puts on the PATH.
pub fn ollama_app_path() -> Option<PathBuf> {
    find_program("ollama")
}

/// Ollama's installer runs it as a system service that starts with the computer. When it is not
/// running, start the server as the user would in a terminal.
pub fn start_ollama() -> Result<(), String> {
    let ollama = ollama_app_path().ok_or("No encuentro Ollama. Instálalo desde ollama.com.")?;
    crate::background(&mut Command::new(ollama))
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("No se pudo abrir Ollama: {error}"))
}

/// The CLI's own login in a terminal window, which stays open only if it fails. The command is
/// one of two fixed lines, never text from outside, so it can go through `sh`.
pub fn open_login(login: &[&str]) -> Result<(), String> {
    let line = login.join(" ");
    let script = format!("{line} || {{ echo; printf 'Pulsa Intro para cerrar. '; read _; }}");
    // The desktop's default terminal first (Debian and Ubuntu), then the usual ones: GNOME's
    // (Ptyxis in recent releases, GNOME Terminal and Console before), KDE's, Xfce's and others.
    let terminals: [&[&str]; 10] = [
        &["x-terminal-emulator", "-e"],
        &["ptyxis", "--"],
        &["gnome-terminal", "--"],
        &["kgx", "--"],
        &["konsole", "-e"],
        &["xfce4-terminal", "-x"],
        &["kitty"],
        &["alacritty", "-e"],
        &["foot"],
        &["xterm", "-e"],
    ];
    for terminal in terminals {
        let started = Command::new(terminal[0]).args(&terminal[1..]).args(["sh", "-c", &script]).spawn();
        if started.is_ok() {
            return Ok(());
        }
    }
    Err(format!("No encuentro una terminal. Abre una y ejecuta: {line}"))
}

/// The app has no terminal when opened from the desktop, so errors go to a window too. GTK
/// calls must run on the main thread, where `setup` and the tray menu run.
pub fn show_error(message: &str) {
    eprintln!("Xplainer: {message}");
    let dialog = gtk::MessageDialog::new(
        None::<&gtk::Window>,
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Error,
        gtk::ButtonsType::Ok,
        message,
    );
    dialog.set_title("Xplainer");
    dialog.run();
    dialog.close();
}

/// A snip taken with the desktop's own screenshot dialog (the Screenshot portal), where the user
/// picks the area, as PNG with its text; `None` when they cancel it. GNOME saves it in the
/// Pictures folder, which the user never asked for: it is read, its text recognized, and removed.
pub fn snip_screen() -> Result<Option<(Vec<u8>, String)>, String> {
    use ashpd::desktop::{screenshot::Screenshot, ResponseError};
    let response = tauri::async_runtime::block_on(async {
        Screenshot::request().interactive(true).send().await?.response()
    });
    let uri = match response {
        Ok(screenshot) => screenshot.uri().as_str().to_string(),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => return Ok(None),
        Err(error) => return Err(format!("El escritorio no hizo la captura: {error}")),
    };
    let path = file_path(&uri).ok_or_else(|| format!("La captura no es un fichero local: {uri}"))?;
    let png = fs::read(&path).map_err(|error| format!("No se pudo leer la captura: {error}"));
    // Gone at once, not after the OCR: closing the app meanwhile would leave it in Pictures.
    let _ = fs::remove_file(&path);
    let png = png?;
    // Without Tesseract, or if it fails, the snip still goes along, to explain it as an image.
    let text = recognize_png(&png).unwrap_or_default();
    Ok(Some((png, text)))
}

/// The text of a PNG, through a private copy in the session's runtime folder (in memory, only
/// the user's, emptied at logout): Tesseract reads files.
fn recognize_png(png: &[u8]) -> Result<String, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let folder = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_nanos()).unwrap_or(0);
    let copy = folder.join(format!("xplainer-snip-{}-{nanos}.png", std::process::id()));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&copy).map_err(|error| error.to_string())?;
    let written = file.write_all(png).map_err(|error| error.to_string());
    drop(file);
    let text = written.and_then(|()| recognize_text(&copy));
    let _ = fs::remove_file(&copy);
    text
}

/// The path of a `file://` URI, with its percent-escapes (`%C3%A1` for "á") decoded.
pub(crate) fn file_path(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let encoded = uri.strip_prefix("file://localhost").or_else(|| uri.strip_prefix("file://"))?.as_bytes();
    let mut path = Vec::with_capacity(encoded.len());
    let mut at = 0;
    while at < encoded.len() {
        let escaped = (encoded[at] == b'%')
            .then(|| encoded.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        match escaped {
            Some(byte) => {
                path.push(byte);
                at += 3;
            }
            None => {
                path.push(encoded[at]);
                at += 1;
            }
        }
    }
    path.starts_with(b"/").then(|| PathBuf::from(std::ffi::OsString::from_vec(path)))
}

/// Reads the text of a PNG file with Tesseract (`tesseract` from the distribution's packages). A
/// Tesseract that hangs is stopped: the next snip must not wait for it.
pub fn recognize_text(png: &std::path::Path) -> Result<String, String> {
    const UNREADABLE: &str = "Tesseract no respondió.";
    let tesseract = find_program("tesseract").ok_or("Tesseract no está instalado.")?;
    let mut list = Command::new(&tesseract);
    list.arg("--list-langs");
    let installed = crate::status_output(list, Duration::from_secs(5)).ok_or(UNREADABLE)?;
    let mut command = Command::new(&tesseract);
    command.arg(png).arg("stdout");
    if let Some(languages) = ocr_languages(&String::from_utf8_lossy(&installed.stdout)) {
        command.args(["-l", &languages]);
    }
    let output = crate::status_output(command, Duration::from_secs(20)).ok_or(UNREADABLE)?;
    if !output.status.success() {
        return Err(format!("Tesseract terminó con {}", output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Spanish and English, the ones of those that are installed (`tesseract --list-langs`): with
/// neither, Tesseract's default.
pub(crate) fn ocr_languages(list: &str) -> Option<String> {
    let installed: Vec<&str> = list.lines().skip(1).map(str::trim).collect();
    let wanted: Vec<&str> = ["spa", "eng"].into_iter().filter(|language| installed.contains(language)).collect();
    (!wanted.is_empty()).then(|| wanted.join("+"))
}

/// The app's identifier, which the desktop needs to know who asks for global shortcuts.
const APP_ID: &str = "com.kiook.xplainer";

/// Global shortcuts on Wayland through the GlobalShortcuts portal (GNOME 48+, KDE): the desktop
/// asks the user once to accept them and then sends each press, by id, to `pressed`. Returns
/// the keys the user accepted, as the desktop names them, while it keeps listening.
pub async fn bind_shortcuts(
    shortcuts: &[(&str, &str, &str)],
    pressed: impl Fn(&str) + Send + 'static,
    changed: impl Fn(Vec<(String, String)>) + Send + 'static,
) -> Result<Vec<(String, String)>, String> {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use futures_util::StreamExt;
    // An app outside Flatpak tells the portal who it is, before any other call; the desktop only
    // believes an identifier with its launcher installed.
    // Without it the desktop may still know the app (a portal older than 1.19 has no registry).
    let registered = match ensure_desktop_file() {
        Ok(()) => match APP_ID.parse() {
            Ok(app_id) => ashpd::register_host_app(app_id).await.map_err(|error| format!("{error}")),
            Err(error) => Err(format!("{error}")),
        },
        Err(error) => Err(error),
    };
    if let Err(error) = registered {
        eprintln!("El escritorio no registró la app: {error}");
    }
    let portal = GlobalShortcuts::new().await.map_err(|error| format!("{error}"))?;
    let session = portal.create_session(Default::default()).await.map_err(|error| format!("{error}"))?;
    let wanted: Vec<NewShortcut> = shortcuts
        .iter()
        .map(|(id, description, trigger)| NewShortcut::new(*id, *description).preferred_trigger(*trigger))
        .collect();
    let bound = portal
        .bind_shortcuts(&session, &wanted, None, Default::default())
        .await
        .and_then(|request| request.response())
        .map_err(|error| format!("{error}"))?;
    let keys = labels(bound.shortcuts());
    let mut presses = portal.receive_activated().await.map_err(|error| format!("{error}"))?;
    let mut changes = portal.receive_shortcuts_changed().await.map_err(|error| format!("{error}"))?;
    tauri::async_runtime::spawn(async move {
        while let Some(change) = changes.next().await {
            changed(labels(change.shortcuts()));
        }
    });
    tauri::async_runtime::spawn(async move {
        // The session lives as long as this task: closing it would unbind the shortcuts.
        let _session = session;
        while let Some(press) = presses.next().await {
            pressed(press.shortcut_id());
        }
    });
    Ok(keys)
}

/// Each shortcut's id and its key, leaving out the ones without a key.
fn labels(shortcuts: &[ashpd::desktop::global_shortcuts::Shortcut]) -> Vec<(String, String)> {
    shortcuts
        .iter()
        .filter_map(|shortcut| Some((shortcut.id().to_string(), shortcut_label(shortcut.trigger_description())?)))
        .collect()
}

/// The key as the popup shows it, from the desktop's description: GNOME says "Pulse <Alt>x".
/// `None` when the user left the shortcut without a key.
pub(crate) fn shortcut_label(description: &str) -> Option<String> {
    let keys = description.split_whitespace().last()?;
    if !keys.starts_with('<') {
        return Some(description.trim().to_string());
    }
    let mut parts: Vec<String> = keys.split('>').filter_map(|part| part.strip_prefix('<')).map(str::to_string).collect();
    parts.push(keys.rsplit('>').next().unwrap_or_default().to_uppercase());
    Some(parts.join("+"))
}

/// Writes a hidden launcher with the app's identifier when the system has none: Tauri's packages
/// name theirs after the product (`Xplainer.desktop`), and the AppImage and dev builds have none.
/// It is rewritten when it points elsewhere (the AppImage moved): the desktop rejects a launcher
/// whose program is missing.
fn ensure_desktop_file() -> Result<(), String> {
    let name = format!("applications/{APP_ID}.desktop");
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or("Sin carpeta personal.")?;
    let system = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    if system.split(':').map(PathBuf::from).any(|dir| dir.join(&name).is_file()) {
        return Ok(());
    }
    // From an AppImage, the program to run is the AppImage, not its mounted copy.
    let program = std::env::var_os("APPIMAGE").map(PathBuf::from).or_else(|| std::env::current_exe().ok()).ok_or("Sin ejecutable.")?;
    let entry = desktop_entry(&program.to_string_lossy());
    let file = home.join(&name);
    if fs::read_to_string(&file).is_ok_and(|current| current == entry) {
        return Ok(());
    }
    fs::create_dir_all(file.parent().unwrap()).map_err(|error| error.to_string())?;
    fs::write(&file, entry).map_err(|error| error.to_string())
}

/// A launcher that stays out of the menu (Tauri's own one is there): only the identity counts.
pub(crate) fn desktop_entry(program: &str) -> String {
    // The Exec key is unescaped as a string first and then unquoted: inside double quotes these
    // four characters take a backslash, written as two (a backslash itself, as four). "%" stays
    // single: the spec doubles it, but GLib then looks for "100%%" and rejects the launcher, and
    // the launcher only gives the identity (checked with GLib on Fedora 45).
    let quoted: String = program
        .chars()
        .map(|c| match c {
            '"' | '`' | '$' => format!("\\\\{c}"),
            '\\' => "\\\\\\\\".to_string(),
            c => c.to_string(),
        })
        .collect();
    format!("[Desktop Entry]\nType=Application\nName=Xplainer\nComment=Explica el texto seleccionado\nExec=\"{quoted}\"\nIcon=xplainer\nNoDisplay=true\n")
}

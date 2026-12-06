use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;
use tracing::{debug, info, warn};
use zbus::Connection;

const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const MPRIS_ROOT_IFACE: &str = "org.mpris.MediaPlayer2";

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesktopAppInfo {
    path: PathBuf,
    stem: String,
    name: String,
    wm_class: Option<String>,
    icon: Option<String>,
    exec: Option<String>,
}

/// Spawns a non-blocking background task to raise/focus or launch the target application.
pub fn spawn_activate_app(
    desktop_entry: Option<String>,
    app_name: String,
    app_icon: String,
    mpris_bus_name: Option<String>,
) {
    tokio::spawn(async move {
        activate_app_async(
            desktop_entry,
            &app_name,
            &app_icon,
            mpris_bus_name.as_deref(),
        )
        .await;
    });
}

async fn activate_app_async(
    desktop_entry: Option<String>,
    app_name: &str,
    app_icon: &str,
    mpris_bus_name: Option<&str>,
) {
    // 1. Try MPRIS2 Raise() first when clicking a music player
    if let Some(bus_name) = mpris_bus_name {
        if let Ok(conn) = Connection::session().await {
            if conn
                .call_method(
                    Some(bus_name),
                    MPRIS_PATH,
                    Some(MPRIS_ROOT_IFACE),
                    "Raise",
                    &(),
                )
                .await
                .is_ok()
            {
                debug!(bus_name, "raised MPRIS player via D-Bus");
            }
        }
    }

    let candidates = build_app_candidates(desktop_entry.as_deref(), app_name, app_icon);
    let desktop_match = find_matching_desktop_file(&candidates);

    // 2. Try focusing an already-open visible window matching StartupWMClass or candidates
    let mut wm_candidates = Vec::new();
    if let Some(ref info) = desktop_match {
        if let Some(ref wm_class) = info.wm_class {
            wm_candidates.push(wm_class.clone());
        }
        wm_candidates.push(info.stem.clone());
    }
    for cand in &candidates {
        if !wm_candidates.iter().any(|w| w.eq_ignore_ascii_case(cand)) {
            wm_candidates.push(cand.clone());
        }
    }

    for wm in &wm_candidates {
        if try_focus_window_by_class(wm).await {
            info!(target_class = %wm, app_name, "focused existing application window");
            return;
        }
    }

    // 3. Launch matching .desktop file cleanly detached
    if let Some(info) = desktop_match {
        if launch_desktop_file(&info.path, &info.stem).await {
            info!(desktop_file = %info.path.display(), app_name, "launched application from desktop entry");
            return;
        }
    }

    // 4. Fallback: try gtk-launch on candidate stems directly
    for cand in &candidates {
        if try_gtk_launch(cand).await {
            info!(desktop_id = %cand, app_name, "launched application via gtk-launch");
            return;
        }
    }

    warn!(
        app_name,
        ?desktop_entry,
        app_icon,
        "could not find running window or .desktop launcher for clicked app"
    );
}

/// Builds prioritized normalized identifiers and common Linux desktop aliases.
pub fn build_app_candidates(
    desktop_entry: Option<&str>,
    app_name: &str,
    app_icon: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |raw: &str| {
        let trimmed = raw.trim().trim_end_matches(".desktop");
        if trimmed.is_empty() {
            return;
        }
        if !out.iter().any(|s: &String| s.eq_ignore_ascii_case(trimmed)) {
            out.push(trimmed.to_string());
        }
        let lower = trimmed.to_ascii_lowercase().replace(' ', "-");
        if !lower.is_empty() && !out.iter().any(|s| s.eq_ignore_ascii_case(&lower)) {
            out.push(lower.clone());
        }
        for alias in known_aliases(&lower) {
            if !out.iter().any(|s| s.eq_ignore_ascii_case(alias)) {
                out.push((*alias).to_string());
            }
        }
    };

    if let Some(entry) = desktop_entry {
        push(entry);
    }
    if !app_icon.is_empty() && !app_icon.starts_with('/') && !app_icon.starts_with("file://") {
        push(app_icon);
    }
    if !app_name.is_empty() {
        push(app_name);
    }
    out
}

fn known_aliases(norm: &str) -> &'static [&'static str] {
    match norm {
        "chrome" | "google-chrome" | "chromium" => &[
            "google-chrome",
            "com.google.Chrome",
            "chromium",
            "chromium-browser",
        ],
        "firefox" | "firefox-esr" => &["firefox-esr", "firefox", "org.mozilla.firefox"],
        "telegram" | "telegram-desktop" | "telegramdesktop" => &[
            "org.telegram.desktop",
            "telegram-desktop",
            "telegramdesktop",
            "Telegram",
        ],
        "discord" => &["discord", "com.discordapp.Discord"],
        "spotify" => &["spotify", "com.spotify.Client"],
        "vlc" => &["vlc", "org.videolan.VLC"],
        "code" | "vscode" | "visual-studio-code" => &["code", "code-oss"],
        "terminal" | "qterminal" | "xfce4-terminal" => {
            &["qterminal", "xfce4-terminal", "xfce4-terminal-emulator"]
        }
        _ => &[],
    }
}

fn xdg_application_dirs() -> Vec<PathBuf> {
    let mut dirs_list = Vec::new();
    if let Some(data_dir) = dirs::data_dir() {
        dirs_list.push(data_dir.join("applications"));
    }
    dirs_list.push(PathBuf::from("/usr/local/share/applications"));
    dirs_list.push(PathBuf::from("/usr/share/applications"));
    dirs_list.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs_list.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs_list
}

fn find_matching_desktop_file(candidates: &[String]) -> Option<DesktopAppInfo> {
    if candidates.is_empty() {
        return None;
    }

    let dirs = xdg_application_dirs();
    // Fast exact filename stem pass first
    for cand in candidates {
        let filename = format!("{cand}.desktop");
        for dir in &dirs {
            let path = dir.join(&filename);
            if path.is_file() {
                if let Some(parsed) = parse_desktop_file(&path) {
                    return Some(parsed);
                }
            }
        }
    }

    // Secondary scan matching Name=, StartupWMClass=, Icon=, or Exec=
    let mut best_match: Option<DesktopAppInfo> = None;
    for dir in &dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(info) = parse_desktop_file(&path) else {
                continue;
            };
            for cand in candidates {
                if info.stem.eq_ignore_ascii_case(cand)
                    || info.name.eq_ignore_ascii_case(cand)
                    || info
                        .wm_class
                        .as_deref()
                        .is_some_and(|w| w.eq_ignore_ascii_case(cand))
                    || info
                        .icon
                        .as_deref()
                        .is_some_and(|ic| ic.eq_ignore_ascii_case(cand))
                    || info
                        .exec
                        .as_deref()
                        .is_some_and(|ex| ex.eq_ignore_ascii_case(cand))
                {
                    return Some(info);
                }
                if best_match.is_none()
                    && info
                        .name
                        .to_ascii_lowercase()
                        .contains(&cand.to_ascii_lowercase())
                {
                    best_match = Some(info.clone());
                }
            }
        }
    }

    best_match
}

fn parse_desktop_file(path: &Path) -> Option<DesktopAppInfo> {
    let contents = std::fs::read_to_string(path).ok()?;
    parse_desktop_contents(path, &contents)
}

fn parse_desktop_contents(path: &Path, contents: &str) -> Option<DesktopAppInfo> {
    let mut in_entry = false;
    let mut is_app = false;
    let mut no_display = false;
    let mut hidden = false;
    let mut name = None;
    let mut wm_class = None;
    let mut icon = None;
    let mut exec_cmd = None;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Type" => is_app = val == "Application",
            "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            "Name" if name.is_none() => name = Some(val.to_string()),
            "StartupWMClass" => wm_class = Some(val.to_string()),
            "Icon" => icon = Some(val.to_string()),
            "Exec" => {
                let first_bin = val
                    .split_whitespace()
                    .next()
                    .and_then(|s| Path::new(s).file_name())
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_string());
                exec_cmd = first_bin;
            }
            _ => {}
        }
    }

    if !is_app || no_display || hidden {
        return None;
    }

    let stem = path.file_stem()?.to_str()?.to_string();
    Some(DesktopAppInfo {
        path: path.to_path_buf(),
        stem: stem.clone(),
        name: name.unwrap_or(stem),
        wm_class,
        icon,
        exec: exec_cmd,
    })
}

async fn try_focus_window_by_class(wm_class: &str) -> bool {
    let Ok(output) = Command::new("xdotool")
        .args(["search", "--onlyvisible", "--class", wm_class])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
    else {
        return false;
    };

    if !output.status.success() {
        return false;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(wid) = stdout.lines().rev().find(|l| !l.trim().is_empty()) else {
        return false;
    };

    Command::new("xdotool")
        .args(["windowactivate", wid.trim()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

async fn launch_desktop_file(path: &Path, stem: &str) -> bool {
    let gio_ok = Command::new("gio")
        .arg("launch")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok();
    if gio_ok {
        return true;
    }
    try_gtk_launch(stem).await
}

async fn try_gtk_launch(desktop_id: &str) -> bool {
    Command::new("gtk-launch")
        .arg(desktop_id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_normalize_and_expand_aliases() {
        let cands = build_app_candidates(Some("google-chrome.desktop"), "Google Chrome", "chrome");
        assert!(cands.iter().any(|c| c == "google-chrome"));
        assert!(cands.iter().any(|c| c == "com.google.Chrome"));
        assert!(cands.iter().any(|c| c == "chromium"));
    }

    #[test]
    fn parses_desktop_entry_and_filters_hidden() {
        let sample = "\
[Desktop Entry]
Type=Application
Name=Telegram Desktop
Exec=telegram-desktop -- %u
Icon=telegram
StartupWMClass=TelegramDesktop
";
        let parsed = parse_desktop_contents(
            Path::new("/usr/share/applications/org.telegram.desktop.desktop"),
            sample,
        )
        .expect("should parse valid desktop entry");
        assert_eq!(parsed.stem, "org.telegram.desktop");
        assert_eq!(parsed.name, "Telegram Desktop");
        assert_eq!(parsed.wm_class.as_deref(), Some("TelegramDesktop"));
        assert_eq!(parsed.icon.as_deref(), Some("telegram"));
        assert_eq!(parsed.exec.as_deref(), Some("telegram-desktop"));

        let hidden = "[Desktop Entry]\nType=Application\nName=Hidden\nNoDisplay=true\n";
        assert!(parse_desktop_contents(Path::new("/tmp/hidden.desktop"), hidden).is_none());
    }
}

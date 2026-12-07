use std::path::{Path, PathBuf};

use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};
use tracing::warn;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum NotifyMode {
    #[default]
    Auto,
    Server,
    Monitor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlacementMode {
    #[default]
    BelowPanel,
    ScreenTop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum DisplayBackendPref {
    #[default]
    Auto,
    X11,
    Wayland,
}

#[derive(Debug, Parser)]
#[command(
    name = "kali-dynamic-island",
    version,
    about = "Linux desktop Dynamic Island overlay with Liquid Glass visuals, MPRIS2 control, and Freedesktop notifications"
)]
pub struct CliArgs {
    /// Notification backend mode: auto, server, or monitor
    #[arg(long, value_enum)]
    pub notify_mode: Option<NotifyMode>,

    /// Top margin in logical pixels
    #[arg(long)]
    pub top_margin: Option<i32>,

    /// Path to custom config.toml file
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Run an interactive demo sequence cycling through island modes
    #[arg(long)]
    pub demo: bool,

    /// Start in XFCE panel-dock-ready mode
    #[arg(long)]
    pub panel_dock: bool,

    /// UI scale factor (0.70 to 1.60, e.g., 1.15)
    #[arg(long)]
    pub scale: Option<f64>,

    /// Tracing log level filter (e.g., error, warn, info, debug, trace)
    #[arg(long, default_value = "info")]
    pub log_level: String,

    /// Run in the foreground instead of detaching into the background
    #[arg(short = 'f', long)]
    pub foreground: bool,

    /// GDK display backend preference: auto (X11/XWayland with Wayland fallback), x11, or wayland
    #[arg(long, value_enum, default_value_t = DisplayBackendPref::Auto)]
    pub backend: DisplayBackendPref,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub top_margin: i32,
    pub placement: PlacementMode,
    pub auto_hide_when_idle: bool,
    pub notify_mode: NotifyMode,
    pub notification_timeout_ms: u64,
    pub opacity: f64,
    pub scale: f64,
    pub enable_http_art: bool,
    pub monitor_index: usize,
    pub pinned: bool,
    pub custom_x: Option<i32>,
    pub custom_y: Option<i32>,
    pub panel_mode: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            top_margin: 6,
            placement: PlacementMode::BelowPanel,
            auto_hide_when_idle: false,
            notify_mode: NotifyMode::Auto,
            notification_timeout_ms: 5000,
            opacity: 0.92,
            scale: 1.0,
            enable_http_art: true,
            monitor_index: 0,
            pinned: true,
            custom_x: None,
            custom_y: None,
            panel_mode: false,
        }
    }
}

impl AppConfig {
    /// Returns the default XDG config path: `$XDG_CONFIG_HOME/kali-dynamic-island/config.toml`.
    pub fn default_config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("kali-dynamic-island").join("config.toml"))
    }

    /// Loads configuration from `explicit_path` or the XDG config location.
    /// Falls back to defaults if the file is missing or malformed.
    pub fn load(explicit_path: Option<&Path>) -> Self {
        let path = explicit_path
            .map(PathBuf::from)
            .or_else(Self::default_config_path);

        let mut cfg = match path {
            Some(ref p) => Self::load_from_path(p),
            None => Self::default(),
        };
        cfg.sanitize();
        cfg
    }

    /// Loads configuration from a specific path, returning defaults on read or parse errors.
    pub fn load_from_path(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(contents) => Self::parse_toml_or_default(&contents, Some(path)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                warn!(
                    path = %path.display(),
                    error = %err,
                    "failed to read config file; falling back to defaults"
                );
                Self::default()
            }
        }
    }

    /// Parses TOML configuration text, falling back to defaults on syntax/type errors.
    pub fn parse_toml_or_default(contents: &str, path: Option<&Path>) -> Self {
        let mut cfg = match toml::from_str::<Self>(contents) {
            Ok(parsed) => parsed,
            Err(err) => {
                warn!(
                    path = path.map(|p| p.display().to_string()).unwrap_or_else(|| "<memory>".into()),
                    error = %err,
                    "malformed config.toml; falling back to defaults"
                );
                Self::default()
            }
        };
        cfg.sanitize();
        cfg
    }

    /// Clamps and validates configuration values.
    pub fn sanitize(&mut self) {
        if !self.opacity.is_finite() {
            self.opacity = 0.92;
        } else {
            self.opacity = self.opacity.clamp(0.4, 1.0);
        }
        if !self.scale.is_finite() {
            self.scale = 1.0;
        } else {
            self.scale = (self.scale.clamp(0.70, 1.60) * 100.0).round() / 100.0;
        }
        self.top_margin = self.top_margin.clamp(-100, 500);
    }

    /// Applies CLI overrides on top of file/default configuration.
    pub fn apply_cli_overrides(&mut self, cli: &CliArgs) {
        if let Some(mode) = cli.notify_mode {
            self.notify_mode = mode;
        }
        if let Some(margin) = cli.top_margin {
            self.top_margin = margin;
        }
        if let Some(scale) = cli.scale {
            self.scale = scale;
        }
        if cli.panel_dock {
            self.panel_mode = true;
        }
        self.sanitize();
    }

    /// Atomically saves configuration to `explicit_path` or the XDG config location.
    pub fn save(&self, explicit_path: Option<&Path>) -> std::io::Result<PathBuf> {
        let path = explicit_path
            .map(PathBuf::from)
            .or_else(Self::default_config_path)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "cannot resolve XDG config directory",
                )
            })?;

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let serialized = toml::to_string_pretty(self)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;

        let tmp_path = path.with_extension("toml.tmp");
        std::fs::write(&tmp_path, serialized)?;
        std::fs::rename(&tmp_path, &path)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.top_margin, 6);
        assert_eq!(cfg.placement, PlacementMode::BelowPanel);
        assert!(!cfg.auto_hide_when_idle);
        assert_eq!(cfg.notify_mode, NotifyMode::Auto);
        assert_eq!(cfg.notification_timeout_ms, 5000);
        assert!((cfg.opacity - 0.92).abs() < f64::EPSILON);
        assert!((cfg.scale - 1.0).abs() < f64::EPSILON);
        assert!(cfg.enable_http_art);
        assert_eq!(cfg.monitor_index, 0);
        assert!(cfg.pinned);
        assert_eq!(cfg.custom_x, None);
        assert_eq!(cfg.custom_y, None);
        assert!(!cfg.panel_mode);
    }

    #[test]
    fn save_and_reload_round_trips_pinned_position() {
        let dir = std::env::temp_dir().join(format!(
            "kdi_cfg_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let path = dir.join("config.toml");
        let cfg = AppConfig {
            pinned: false,
            custom_x: Some(960),
            custom_y: Some(12),
            scale: 1.25,
            auto_hide_when_idle: true,
            ..AppConfig::default()
        };
        cfg.save(Some(&path)).expect("save config");
        let reloaded = AppConfig::load_from_path(&path);
        assert_eq!(reloaded, cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_toml_merges_with_defaults() {
        let toml = r#"
top_margin = 14
placement = "screen_top"
notify_mode = "monitor"
"#;
        let cfg = AppConfig::parse_toml_or_default(toml, None);
        assert_eq!(cfg.top_margin, 14);
        assert_eq!(cfg.placement, PlacementMode::ScreenTop);
        assert_eq!(cfg.notify_mode, NotifyMode::Monitor);
        assert_eq!(cfg.notification_timeout_ms, 5000);
        assert!((cfg.opacity - 0.92).abs() < f64::EPSILON);
    }

    #[test]
    fn malformed_toml_falls_back_gracefully() {
        let malformed = "top_margin = [unclosed";
        let cfg = AppConfig::parse_toml_or_default(malformed, None);
        assert_eq!(cfg, AppConfig::default());
    }

    #[test]
    fn missing_file_falls_back_to_defaults() {
        let path = Path::new("/nonexistent/kali-dynamic-island-test/config.toml");
        let cfg = AppConfig::load_from_path(path);
        assert_eq!(cfg, AppConfig::default());
    }

    #[test]
    fn opacity_is_clamped_and_nan_safe() {
        let low = AppConfig::parse_toml_or_default("opacity = 0.1", None);
        assert!((low.opacity - 0.4).abs() < f64::EPSILON);

        let high = AppConfig::parse_toml_or_default("opacity = 1.8", None);
        assert!((high.opacity - 1.0).abs() < f64::EPSILON);

        let mut nan_cfg = AppConfig {
            opacity: f64::NAN,
            ..AppConfig::default()
        };
        nan_cfg.sanitize();
        assert!((nan_cfg.opacity - 0.92).abs() < f64::EPSILON);
    }

    #[test]
    fn cli_overrides_take_precedence() {
        let cli = CliArgs::parse_from([
            "kali-dynamic-island",
            "--notify-mode",
            "server",
            "--top-margin",
            "18",
            "--demo",
            "--log-level",
            "debug",
        ]);
        let mut cfg = AppConfig::default();
        cfg.apply_cli_overrides(&cli);
        assert_eq!(cfg.notify_mode, NotifyMode::Server);
        assert_eq!(cfg.top_margin, 18);
        assert!(cli.demo);
        assert_eq!(cli.log_level, "debug");
        assert!(!cli.foreground);
        assert_eq!(cli.backend, DisplayBackendPref::Auto);

        let fg_cli = CliArgs::parse_from(["kali-dynamic-island", "-f", "--backend", "wayland"]);
        assert!(fg_cli.foreground);
        assert_eq!(fg_cli.backend, DisplayBackendPref::Wayland);
    }
}

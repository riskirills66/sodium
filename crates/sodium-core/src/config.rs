//! Strict configuration loading and validation (R28, R29, R30).

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// A configuration or configuration-file error. Displays with the visible `config error:` prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    detail: String,
}

impl ConfigError {
    pub(crate) fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "config error: {}", self.detail)
    }
}

impl std::error::Error for ConfigError {}

/// An RGB colour parsed from `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// Inner padding around the native client's rendered grid, in pixels, per side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChromePadding {
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub left: u32,
}

impl ChromePadding {
    fn uniform(pixels: u32) -> Self {
        Self {
            top: pixels,
            right: pixels,
            bottom: pixels,
            left: pixels,
        }
    }

    fn is_uniform(self) -> bool {
        self.top == self.right && self.right == self.bottom && self.bottom == self.left
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromeConfig {
    pub enabled: bool,
    /// Inner padding around the native client's rendered grid, in pixels.
    pub padding: ChromePadding,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FontConfig {
    pub family: String,
    pub size: f64,
    pub fallback: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColorsConfig {
    pub palette: [Rgb; 16],
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
    /// How much unfocused panes are dimmed toward the background (0.0 = off, 1.0 = background).
    pub unfocused_dim: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundConfig {
    pub opacity: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabsPosition {
    Top,
    Bottom,
}

/// Maximum rendered width of a tab title in cells, including any trailing `...`.
pub const DEFAULT_TITLE_MAX_WIDTH: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabsConfig {
    pub position: TabsPosition,
    /// Optional styled tmux-like format for inactive tabs.
    pub format: Option<String>,
    /// Optional styled tmux-like format for the active tab.
    pub current_format: Option<String>,
    /// Maximum rendered title width in cells (`4..=128`, including `...`).
    pub max_title_width: usize,
}

/// Box-drawing line style for tiled pane dividers and the floating-pane border.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderLines {
    #[default]
    Single,
    Double,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PanesConfig {
    pub border_lines: BorderLines,
    /// Optional foreground colour for border segments adjacent to the focused pane.
    pub active_border_color: Option<Rgb>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadConfig {
    pub remote_dir: String,
    pub max_mb: u32,
}

/// Raw `keys` table: grammar validation and defaults are applied by `keymap` (T1.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeysConfig {
    pub leader: String,
    pub bind: BTreeMap<String, String>,
}

/// Configurable cell-rendered status row formats (tmux-like `#{token}` placeholders).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusConfig {
    pub left: String,
    pub right: String,
}

/// Lua config overrides and plugin discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LuaConfig {
    pub enabled: bool,
    pub init: Option<String>,
    pub plugins_dir: Option<String>,
}

impl Default for LuaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            init: None,
            plugins_dir: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    pub chrome: ChromeConfig,
    pub font: FontConfig,
    pub colors: ColorsConfig,
    pub background: BackgroundConfig,
    pub tabs: TabsConfig,
    pub panes: PanesConfig,
    pub upload: UploadConfig,
    pub shell: Option<String>,
    pub keys: KeysConfig,
    pub status: StatusConfig,
    pub lua: LuaConfig,
    /// Directory containing `config.toml`; used to resolve default Lua scripts. Never serialized.
    pub source_dir: Option<PathBuf>,
}

pub const DEFAULT_PALETTE: [&str; 16] = [
    "#000000", "#cd3131", "#0dbc79", "#e5e510", "#2472c8", "#bc3fbc", "#11a8cd", "#e5e5e5",
    "#666666", "#f14c4c", "#23d18b", "#f5f543", "#3b8eea", "#d670d6", "#29b8db", "#ffffff",
];

pub const DEFAULT_REMOTE_DIR: &str = "/tmp/sodium-uploads";
pub const DEFAULT_LEADER: &str = "ctrl+b";
pub const DEFAULT_MAX_MB: u32 = 20;

impl Default for ChromeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            padding: ChromePadding::default(),
        }
    }
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: "monospace".to_string(),
            size: 13.0,
            fallback: Vec::new(),
        }
    }
}

impl Default for ColorsConfig {
    fn default() -> Self {
        let mut palette = [Rgb::new(0, 0, 0); 16];
        for (slot, hex) in palette.iter_mut().zip(DEFAULT_PALETTE) {
            *slot = parse_hex(hex).expect("built-in palette is valid");
        }
        Self {
            palette,
            foreground: parse_hex("#e5e5e5").expect("built-in color is valid"),
            background: parse_hex("#000000").expect("built-in color is valid"),
            cursor: parse_hex("#ffffff").expect("built-in color is valid"),
            selection: parse_hex("#44475a").expect("built-in color is valid"),
            unfocused_dim: 0.45,
        }
    }
}

impl Default for BackgroundConfig {
    fn default() -> Self {
        Self { opacity: 1.0 }
    }
}

impl Default for TabsConfig {
    fn default() -> Self {
        Self {
            position: TabsPosition::Top,
            format: None,
            current_format: None,
            max_title_width: DEFAULT_TITLE_MAX_WIDTH,
        }
    }
}

impl Default for UploadConfig {
    fn default() -> Self {
        Self {
            remote_dir: DEFAULT_REMOTE_DIR.to_string(),
            max_mb: DEFAULT_MAX_MB,
        }
    }
}

impl Default for KeysConfig {
    fn default() -> Self {
        Self {
            leader: DEFAULT_LEADER.to_string(),
            bind: BTreeMap::new(),
        }
    }
}

/// Operating-specific config path resolution table (R28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

/// Resolve the config file path for `platform` from environment variables supplied by `get_var`.
pub fn config_path_with(
    platform: Platform,
    get_var: impl Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    let non_empty = |key: &str| get_var(key).filter(|value| !value.is_empty());
    match platform {
        Platform::Linux => {
            if let Some(xdg) = non_empty("XDG_CONFIG_HOME") {
                Some(PathBuf::from(xdg).join("sodium").join("config.toml"))
            } else {
                non_empty("HOME").map(|home| {
                    PathBuf::from(home)
                        .join(".config")
                        .join("sodium")
                        .join("config.toml")
                })
            }
        }
        Platform::MacOs => non_empty("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("sodium")
                .join("config.toml")
        }),
        Platform::Windows => non_empty("APPDATA")
            .map(|appdata| PathBuf::from(appdata).join("sodium").join("config.toml")),
    }
}

/// The config path for the compiled target from the process environment.
pub fn default_config_path() -> Option<PathBuf> {
    let platform = if cfg!(target_os = "windows") {
        Platform::Windows
    } else if cfg!(target_os = "macos") {
        Platform::MacOs
    } else {
        Platform::Linux
    };
    config_path_with(platform, |key| std::env::var(key).ok())
}

/// The path a config read opens. Windows admin sessions are elevated, and Windows refuses to let
/// an elevated token traverse reparse points created by a non-elevated process
/// (`ERROR_UNTRUSTED_MOUNT_POINT`, os error 448); resolving the link targets yields a readable path.
fn config_read_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    #[cfg(windows)]
    if std::fs::metadata(path).is_err_and(|error| error.raw_os_error() == Some(448)) {
        return std::borrow::Cow::Owned(resolve_reparse_points(path));
    }
    std::borrow::Cow::Borrowed(path)
}

/// Replace every junction/symlink along `path` with its target.
#[cfg(windows)]
fn resolve_reparse_points(path: &Path) -> PathBuf {
    const NT_PREFIX: &str = r"\??\";
    let mut resolved = PathBuf::new();
    for component in path.components() {
        resolved.push(component);
        let Ok(mut target) = std::fs::read_link(&resolved) else {
            continue;
        };
        if let Some(stripped) = target
            .to_str()
            .and_then(|text| text.strip_prefix(NT_PREFIX))
            .map(str::to_owned)
        {
            target = PathBuf::from(stripped);
        }
        resolved = if target.is_absolute() {
            target
        } else {
            match resolved.parent().map(Path::to_path_buf) {
                Some(parent) => parent.join(&target),
                None => target,
            }
        };
    }
    resolved
}

impl Config {
    /// Load the process's config file, using defaults when it does not exist.
    pub fn load() -> Result<Self, ConfigError> {
        match default_config_path() {
            Some(path) => Self::load_from(&path),
            None => Ok(Self::default()),
        }
    }

    /// Load a specific config file, using defaults when it does not exist.
    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        let resolved = config_read_path(path);
        let path = resolved.as_ref();
        match std::fs::metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(ConfigError::new(format!(
                    "cannot read '{}': {error}",
                    path.display()
                )));
            }
            Ok(metadata) if metadata.is_dir() => {
                return Err(ConfigError::new(format!(
                    "cannot read '{}': is a directory",
                    path.display()
                )));
            }
            Ok(_) => {}
        }
        let text = std::fs::read_to_string(path).map_err(|error| {
            ConfigError::new(format!("cannot read '{}': {error}", path.display()))
        })?;
        let mut config = Self::parse(&text)?;
        config.source_dir = path.parent().map(Path::to_path_buf);
        if config.lua.enabled {
            config = crate::lua::apply_config_script(&config)?;
        }
        Ok(config)
    }

    /// Parse and strictly validate a TOML configuration document.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let table: toml::Table = text
            .parse()
            .map_err(|error| ConfigError::new(format!("invalid TOML: {error}")))?;
        Self::from_table(table)
    }

    pub(crate) fn from_table(mut root: toml::Table) -> Result<Self, ConfigError> {
        let mut config = Config::default();

        if let Some(value) = root.remove("shell") {
            let shell = parse_string(value, "shell")?;
            if shell.is_empty() {
                return Err(ConfigError::new("'shell' must not be empty"));
            }
            if shell.contains('\0') {
                return Err(ConfigError::new("'shell' must not contain NUL"));
            }
            config.shell = Some(shell);
        }

        if let Some(section) = Section::open(&mut root, "chrome")? {
            let mut section = section;
            if let Some(value) = section.take("enabled") {
                config.chrome.enabled = parse_bool(value, "chrome.enabled")?;
            }
            if let Some(value) = section.take("padding") {
                config.chrome.padding =
                    ChromePadding::uniform(parse_padding(value, "chrome.padding")?);
            }
            if let Some(value) = section.take("padding_top") {
                config.chrome.padding.top = parse_padding(value, "chrome.padding_top")?;
            }
            if let Some(value) = section.take("padding_right") {
                config.chrome.padding.right = parse_padding(value, "chrome.padding_right")?;
            }
            if let Some(value) = section.take("padding_bottom") {
                config.chrome.padding.bottom = parse_padding(value, "chrome.padding_bottom")?;
            }
            if let Some(value) = section.take("padding_left") {
                config.chrome.padding.left = parse_padding(value, "chrome.padding_left")?;
            }
            section.finish()?;
        }

        if let Some(section) = Section::open(&mut root, "font")? {
            let mut section = section;
            if let Some(value) = section.take("family") {
                let family = parse_string(value, "font.family")?;
                if family.is_empty() {
                    return Err(ConfigError::new("'font.family' must not be empty"));
                }
                config.font.family = family;
            }
            if let Some(value) = section.take("size") {
                let size = parse_float(value, "font.size")?;
                if !size.is_finite() || size <= 0.0 {
                    return Err(ConfigError::new(
                        "'font.size' must be a finite number greater than 0",
                    ));
                }
                config.font.size = size;
            }
            if let Some(value) = section.take("fallback") {
                let items = match value {
                    toml::Value::Array(items) => items,
                    _ => return Err(wrong_type("font.fallback", "array of strings")),
                };
                let mut fallback = Vec::with_capacity(items.len());
                for item in items {
                    let name = parse_string(item, "font.fallback")?;
                    if name.is_empty() {
                        return Err(ConfigError::new(
                            "'font.fallback' entries must not be empty",
                        ));
                    }
                    fallback.push(name);
                }
                config.font.fallback = fallback;
            }
            section.finish()?;
        }

        if let Some(section) = Section::open(&mut root, "colors")? {
            let mut section = section;
            if let Some(value) = section.take("palette") {
                let items = match value {
                    toml::Value::Array(items) => items,
                    _ => return Err(wrong_type("colors.palette", "array of 16 colors")),
                };
                if items.len() != 16 {
                    return Err(ConfigError::new(
                        "'colors.palette' must contain exactly 16 colors",
                    ));
                }
                for (slot, item) in config.colors.palette.iter_mut().zip(items) {
                    *slot = parse_color(item, "colors.palette")?;
                }
            }
            if let Some(value) = section.take("foreground") {
                config.colors.foreground = parse_color(value, "colors.foreground")?;
            }
            if let Some(value) = section.take("background") {
                config.colors.background = parse_color(value, "colors.background")?;
            }
            if let Some(value) = section.take("cursor") {
                config.colors.cursor = parse_color(value, "colors.cursor")?;
            }
            if let Some(value) = section.take("selection") {
                config.colors.selection = parse_color(value, "colors.selection")?;
            }
            if let Some(value) = section.take("unfocused_dim") {
                let dim = parse_float(value, "colors.unfocused_dim")?;
                if !dim.is_finite() || !(0.0..=1.0).contains(&dim) {
                    return Err(ConfigError::new(
                        "'colors.unfocused_dim' must be a finite number between 0.0 and 1.0",
                    ));
                }
                config.colors.unfocused_dim = dim;
            }
            section.finish()?;
        }

        if let Some(section) = Section::open(&mut root, "background")? {
            let mut section = section;
            if let Some(value) = section.take("opacity") {
                let opacity = parse_float(value, "background.opacity")?;
                if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
                    return Err(ConfigError::new(
                        "'background.opacity' must be a finite number between 0.0 and 1.0",
                    ));
                }
                config.background.opacity = opacity;
            }
            section.finish()?;
        }

        if let Some(section) = Section::open(&mut root, "tabs")? {
            let mut section = section;
            if let Some(value) = section.take("position") {
                let position = parse_string(value, "tabs.position")?;
                config.tabs.position = match position.as_str() {
                    "top" => TabsPosition::Top,
                    "bottom" => TabsPosition::Bottom,
                    _ => {
                        return Err(ConfigError::new(
                            "'tabs.position' must be 'top' or 'bottom'",
                        ));
                    }
                };
            }
            if let Some(value) = section.take("format") {
                let format = parse_string(value, "tabs.format")?;
                validate_status_format(&format, "tabs.format")?;
                config.tabs.format = Some(format);
            }
            if let Some(value) = section.take("current_format") {
                let format = parse_string(value, "tabs.current_format")?;
                validate_status_format(&format, "tabs.current_format")?;
                config.tabs.current_format = Some(format);
            }
            if let Some(value) = section.take("max_title_width") {
                let width = match value {
                    toml::Value::Integer(number) => number,
                    _ => return Err(wrong_type("tabs.max_title_width", "integer")),
                };
                if !(4..=128).contains(&width) {
                    return Err(ConfigError::new(
                        "'tabs.max_title_width' must be between 4 and 128",
                    ));
                }
                config.tabs.max_title_width = width as usize;
            }
            section.finish()?;
        }

        if let Some(section) = Section::open(&mut root, "panes")? {
            let mut section = section;
            if let Some(value) = section.take("border_lines") {
                let lines = parse_string(value, "panes.border_lines")?;
                config.panes.border_lines = match lines.as_str() {
                    "single" => BorderLines::Single,
                    "double" => BorderLines::Double,
                    _ => {
                        return Err(ConfigError::new(
                            "'panes.border_lines' must be 'single' or 'double'",
                        ));
                    }
                };
            }
            if let Some(value) = section.take("active_border_color") {
                config.panes.active_border_color =
                    Some(parse_color(value, "panes.active_border_color")?);
            }
            section.finish()?;
        }

        if let Some(section) = Section::open(&mut root, "upload")? {
            let mut section = section;
            if let Some(value) = section.take("remote_dir") {
                let dir = parse_string(value, "upload.remote_dir")?;
                validate_remote_dir(&dir)?;
                config.upload.remote_dir = dir;
            }
            if let Some(value) = section.take("max_mb") {
                let max_mb = match value {
                    toml::Value::Integer(number) => number,
                    _ => return Err(wrong_type("upload.max_mb", "integer")),
                };
                if !(1..=4096).contains(&max_mb) {
                    return Err(ConfigError::new(
                        "'upload.max_mb' must be an integer between 1 and 4096",
                    ));
                }
                config.upload.max_mb = max_mb as u32;
            }
            section.finish()?;
        }

        if let Some(section) = Section::open(&mut root, "keys")? {
            let mut section = section;
            if let Some(value) = section.take("leader") {
                config.keys.leader = parse_string(value, "keys.leader")?;
            }
            if let Some(value) = section.take("bind") {
                let table = match value {
                    toml::Value::Table(table) => table,
                    _ => return Err(wrong_type("keys.bind", "table")),
                };
                for (action, value) in table {
                    let spec = parse_string(value, &format!("keys.bind.{action}"))?;
                    config.keys.bind.insert(action, spec);
                }
            }
            section.finish()?;
        }

        if let Some(section) = Section::open(&mut root, "status")? {
            let mut section = section;
            if let Some(value) = section.take("left") {
                let left = parse_string(value, "status.left")?;
                validate_status_format(&left, "status.left")?;
                config.status.left = left;
            }
            if let Some(value) = section.take("right") {
                let right = parse_string(value, "status.right")?;
                validate_status_format(&right, "status.right")?;
                config.status.right = right;
            }
            section.finish()?;
        }

        if let Some(section) = Section::open(&mut root, "lua")? {
            let mut section = section;
            if let Some(value) = section.take("enabled") {
                config.lua.enabled = parse_bool(value, "lua.enabled")?;
            }
            if let Some(value) = section.take("init") {
                let init = parse_string(value, "lua.init")?;
                validate_script_path(&init, "lua.init")?;
                config.lua.init = Some(init);
            }
            if let Some(value) = section.take("plugins_dir") {
                let plugins = parse_string(value, "lua.plugins_dir")?;
                validate_script_path(&plugins, "lua.plugins_dir")?;
                config.lua.plugins_dir = Some(plugins);
            }
            section.finish()?;
        }

        if let Some((key, _)) = root.iter().next() {
            return Err(ConfigError::new(format!("unknown key '{key}'")));
        }

        crate::keymap::validate_keys(&config.keys)
            .map_err(|error| ConfigError::new(error.to_string()))?;
        Ok(config)
    }

    /// Serialize the current config back to the strict TOML table shape (used by Lua overrides).
    pub(crate) fn to_table(&self) -> toml::Table {
        fn table(value: toml::Value) -> toml::Value {
            value
        }
        let mut root = toml::Table::new();
        if let Some(shell) = &self.shell {
            root.insert("shell".to_string(), toml::Value::String(shell.clone()));
        }
        let mut chrome = toml::Table::new();
        chrome.insert(
            "enabled".to_string(),
            toml::Value::Boolean(self.chrome.enabled),
        );
        let padding = self.chrome.padding;
        if padding.is_uniform() {
            chrome.insert(
                "padding".to_string(),
                toml::Value::Integer(i64::from(padding.top)),
            );
        } else {
            for (key, value) in [
                ("padding_top", padding.top),
                ("padding_right", padding.right),
                ("padding_bottom", padding.bottom),
                ("padding_left", padding.left),
            ] {
                chrome.insert(key.to_string(), toml::Value::Integer(i64::from(value)));
            }
        }
        root.insert("chrome".to_string(), table(toml::Value::Table(chrome)));

        let mut font = toml::Table::new();
        font.insert(
            "family".to_string(),
            toml::Value::String(self.font.family.clone()),
        );
        font.insert("size".to_string(), toml::Value::Float(self.font.size));
        font.insert(
            "fallback".to_string(),
            toml::Value::Array(
                self.font
                    .fallback
                    .iter()
                    .map(|item| toml::Value::String(item.clone()))
                    .collect(),
            ),
        );
        root.insert("font".to_string(), toml::Value::Table(font));

        let mut colors = toml::Table::new();
        colors.insert(
            "palette".to_string(),
            toml::Value::Array(
                self.colors
                    .palette
                    .iter()
                    .map(|rgb| toml::Value::String(hex_color(*rgb)))
                    .collect(),
            ),
        );
        colors.insert(
            "foreground".to_string(),
            toml::Value::String(hex_color(self.colors.foreground)),
        );
        colors.insert(
            "background".to_string(),
            toml::Value::String(hex_color(self.colors.background)),
        );
        colors.insert(
            "cursor".to_string(),
            toml::Value::String(hex_color(self.colors.cursor)),
        );
        colors.insert(
            "selection".to_string(),
            toml::Value::String(hex_color(self.colors.selection)),
        );
        colors.insert(
            "unfocused_dim".to_string(),
            toml::Value::Float(self.colors.unfocused_dim),
        );
        root.insert("colors".to_string(), toml::Value::Table(colors));

        let mut background = toml::Table::new();
        background.insert(
            "opacity".to_string(),
            toml::Value::Float(self.background.opacity),
        );
        root.insert("background".to_string(), toml::Value::Table(background));

        let mut tabs = toml::Table::new();
        tabs.insert(
            "position".to_string(),
            toml::Value::String(
                match self.tabs.position {
                    TabsPosition::Top => "top",
                    TabsPosition::Bottom => "bottom",
                }
                .to_string(),
            ),
        );
        if let Some(format) = &self.tabs.format {
            tabs.insert("format".to_string(), toml::Value::String(format.clone()));
        }
        if let Some(format) = &self.tabs.current_format {
            tabs.insert(
                "current_format".to_string(),
                toml::Value::String(format.clone()),
            );
        }
        tabs.insert(
            "max_title_width".to_string(),
            toml::Value::Integer(self.tabs.max_title_width as i64),
        );
        root.insert("tabs".to_string(), toml::Value::Table(tabs));

        let mut panes = toml::Table::new();
        panes.insert(
            "border_lines".to_string(),
            toml::Value::String(
                match self.panes.border_lines {
                    BorderLines::Single => "single",
                    BorderLines::Double => "double",
                }
                .to_string(),
            ),
        );
        if let Some(color) = self.panes.active_border_color {
            panes.insert(
                "active_border_color".to_string(),
                toml::Value::String(hex_color(color)),
            );
        }
        root.insert("panes".to_string(), toml::Value::Table(panes));

        let mut upload = toml::Table::new();
        upload.insert(
            "remote_dir".to_string(),
            toml::Value::String(self.upload.remote_dir.clone()),
        );
        upload.insert(
            "max_mb".to_string(),
            toml::Value::Integer(i64::from(self.upload.max_mb)),
        );
        root.insert("upload".to_string(), toml::Value::Table(upload));

        let mut keys = toml::Table::new();
        keys.insert(
            "leader".to_string(),
            toml::Value::String(self.keys.leader.clone()),
        );
        let mut bind = toml::Table::new();
        for (name, spec) in &self.keys.bind {
            bind.insert(name.clone(), toml::Value::String(spec.clone()));
        }
        keys.insert("bind".to_string(), toml::Value::Table(bind));
        root.insert("keys".to_string(), toml::Value::Table(keys));

        let mut status = toml::Table::new();
        status.insert(
            "left".to_string(),
            toml::Value::String(self.status.left.clone()),
        );
        status.insert(
            "right".to_string(),
            toml::Value::String(self.status.right.clone()),
        );
        root.insert("status".to_string(), toml::Value::Table(status));

        let mut lua = toml::Table::new();
        lua.insert(
            "enabled".to_string(),
            toml::Value::Boolean(self.lua.enabled),
        );
        if let Some(init) = &self.lua.init {
            lua.insert("init".to_string(), toml::Value::String(init.clone()));
        }
        if let Some(dir) = &self.lua.plugins_dir {
            lua.insert("plugins_dir".to_string(), toml::Value::String(dir.clone()));
        }
        root.insert("lua".to_string(), toml::Value::Table(lua));
        root
    }
}

fn hex_color(color: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
}

fn validate_status_format(text: &str, key: &str) -> Result<(), ConfigError> {
    if text.chars().count() > 1024 {
        return Err(ConfigError::new(format!(
            "'{key}' must be at most 1024 characters"
        )));
    }
    if text.chars().any(|ch| ch.is_control()) {
        return Err(ConfigError::new(format!(
            "'{key}' must not contain control characters"
        )));
    }
    crate::status::validate_style_directives(text)
        .map_err(|error| ConfigError::new(format!("'{key}' {error}")))?;
    Ok(())
}

fn validate_script_path(text: &str, key: &str) -> Result<(), ConfigError> {
    if text.is_empty() {
        return Err(ConfigError::new(format!("'{key}' must not be empty")));
    }
    if text.contains('\0') {
        return Err(ConfigError::new(format!("'{key}' must not contain NUL")));
    }
    Ok(())
}

struct Section {
    name: String,
    table: toml::Table,
}

impl Section {
    fn open(root: &mut toml::Table, name: &str) -> Result<Option<Self>, ConfigError> {
        let value = match root.remove(name) {
            Some(value) => value,
            None => return Ok(None),
        };
        match value {
            toml::Value::Table(table) => Ok(Some(Self {
                name: name.to_string(),
                table,
            })),
            _ => Err(wrong_type(name, "table")),
        }
    }

    fn take(&mut self, key: &str) -> Option<toml::Value> {
        self.table.remove(key)
    }

    fn finish(self) -> Result<(), ConfigError> {
        if let Some((key, _)) = self.table.iter().next() {
            return Err(ConfigError::new(format!(
                "unknown key '{}.{key}'",
                self.name
            )));
        }
        Ok(())
    }
}

fn wrong_type(key: &str, expected: &str) -> ConfigError {
    ConfigError::new(format!("'{key}' must be a {expected}"))
}

fn parse_bool(value: toml::Value, key: &str) -> Result<bool, ConfigError> {
    match value {
        toml::Value::Boolean(value) => Ok(value),
        _ => Err(wrong_type(key, "boolean")),
    }
}

fn parse_string(value: toml::Value, key: &str) -> Result<String, ConfigError> {
    match value {
        toml::Value::String(value) => Ok(value),
        _ => Err(wrong_type(key, "string")),
    }
}

fn parse_float(value: toml::Value, key: &str) -> Result<f64, ConfigError> {
    match value {
        toml::Value::Float(value) => Ok(value),
        _ => Err(wrong_type(key, "float")),
    }
}

fn parse_padding(value: toml::Value, key: &str) -> Result<u32, ConfigError> {
    let number = match value {
        toml::Value::Integer(number) => number,
        _ => return Err(wrong_type(key, "integer")),
    };
    if !(0..=256).contains(&number) {
        return Err(ConfigError::new(format!(
            "'{key}' must be an integer between 0 and 256"
        )));
    }
    Ok(number as u32)
}

fn parse_color(value: toml::Value, key: &str) -> Result<Rgb, ConfigError> {
    let text = parse_string(value, key)?;
    parse_hex(&text).ok_or_else(|| ConfigError::new(format!("'{key}' must be a #rrggbb color")))
}

fn parse_hex(text: &str) -> Option<Rgb> {
    let bytes = text.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let r = u8::from_str_radix(&text[1..3], 16).ok()?;
    let g = u8::from_str_radix(&text[3..5], 16).ok()?;
    let b = u8::from_str_radix(&text[5..7], 16).ok()?;
    Some(Rgb::new(r, g, b))
}

fn validate_remote_dir(dir: &str) -> Result<(), ConfigError> {
    if dir.is_empty() {
        return Err(ConfigError::new("'upload.remote_dir' must not be empty"));
    }
    if dir.contains('\0') {
        return Err(ConfigError::new("'upload.remote_dir' must not contain NUL"));
    }
    let bytes = dir.as_bytes();
    let posix = bytes[0] == b'/';
    let windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let windows_unc = bytes.len() >= 3 && bytes[0] == b'\\' && bytes[1] == b'\\';
    if posix || windows_drive || windows_unc {
        Ok(())
    } else {
        Err(ConfigError::new(
            "'upload.remote_dir' must be an absolute POSIX or Windows path",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(text: &str) -> Config {
        Config::parse(text).expect("config should be valid")
    }

    fn parse_err(text: &str) -> String {
        Config::parse(text)
            .expect_err("config should be invalid")
            .to_string()
    }

    #[test]
    fn config_missing_file_uses_defaults() {
        let missing = std::env::temp_dir().join(format!(
            "sodium-missing-{}-{}.toml",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_file(&missing);
        let config = Config::load_from(&missing).expect("missing file is defaults");
        assert_eq!(config, Config::default());
        assert!(config.chrome.enabled);
        assert_eq!(config.chrome.padding, ChromePadding::default());
        assert_eq!(config.font.family, "monospace");
        assert_eq!(config.font.size, 13.0);
        assert!(config.font.fallback.is_empty());
        assert_eq!(config.colors.foreground, Rgb::new(0xe5, 0xe5, 0xe5));
        assert_eq!(config.colors.background, Rgb::new(0, 0, 0));
        assert_eq!(config.colors.cursor, Rgb::new(0xff, 0xff, 0xff));
        assert_eq!(config.colors.selection, Rgb::new(0x44, 0x47, 0x5a));
        assert_eq!(config.colors.unfocused_dim, 0.45);
        assert_eq!(config.background.opacity, 1.0);
        assert_eq!(config.tabs.position, TabsPosition::Top);
        assert_eq!(config.panes.border_lines, BorderLines::Single);
        assert_eq!(config.panes.active_border_color, None);
        assert_eq!(config.upload.remote_dir, "/tmp/sodium-uploads");
        assert_eq!(config.upload.max_mb, 20);
        assert_eq!(config.shell, None);
        assert_eq!(config.keys.leader, "ctrl+b");
        assert!(config.keys.bind.is_empty());
        assert!(config.status.left.is_empty());
        assert!(config.status.right.is_empty());
        assert!(config.lua.enabled);
        assert_eq!(config.lua.init, None);
        assert_eq!(config.lua.plugins_dir, None);
        let mut expected_palette = [Rgb::new(0, 0, 0); 16];
        for (slot, hex) in expected_palette.iter_mut().zip(DEFAULT_PALETTE) {
            *slot = parse_hex(hex).unwrap();
        }
        assert_eq!(config.colors.palette, expected_palette);
    }

    #[test]
    fn config_full_valid_file_parses() {
        let text = r##"
            shell = "C:\\Program Files\\PowerShell\\pwsh.exe"

            [chrome]
            enabled = false
            padding = 12
            padding_top = 0
            padding_right = 4

            [font]
            family = "JetBrains Mono"
            size = 15.5
            fallback = ["Noto Sans Mono", "Consolas"]

            [colors]
            palette = [
                "#111111", "#222222", "#333333", "#444444",
                "#555555", "#666666", "#777777", "#888888",
                "#999999", "#AAAAAA", "#BBBBBB", "#CCCCCC",
                "#DDDDDD", "#EEEEEE", "#123456", "#ABCDEF",
            ]
            foreground = "#F0E0D0"
            background = "#102030"
            cursor = "#00ff00"
            selection = "#abcdef"

            [background]
            opacity = 0.75

            [tabs]
            position = "bottom"

            [upload]
            remote_dir = "C:\\Users\\me\\uploads"
            max_mb = 1

            [keys]
            leader = "ctrl+a"

            [keys.bind]
            new-tab = "ctrl+t"
            detach = "leader q"
        "##;
        let config = parse_ok(text);
        assert_eq!(
            config.shell.as_deref(),
            Some("C:\\Program Files\\PowerShell\\pwsh.exe")
        );
        assert!(!config.chrome.enabled);
        assert_eq!(
            config.chrome.padding,
            ChromePadding {
                top: 0,
                right: 4,
                bottom: 12,
                left: 12,
            }
        );
        assert_eq!(config.font.family, "JetBrains Mono");
        assert_eq!(config.font.size, 15.5);
        assert_eq!(
            config.font.fallback,
            vec!["Noto Sans Mono".to_string(), "Consolas".to_string()]
        );
        assert_eq!(config.colors.palette[0], Rgb::new(0x11, 0x11, 0x11));
        assert_eq!(config.colors.palette[15], Rgb::new(0xab, 0xcd, 0xef));
        assert_eq!(config.colors.foreground, Rgb::new(0xf0, 0xe0, 0xd0));
        assert_eq!(config.colors.background, Rgb::new(0x10, 0x20, 0x30));
        assert_eq!(config.colors.cursor, Rgb::new(0, 0xff, 0));
        assert_eq!(config.colors.selection, Rgb::new(0xab, 0xcd, 0xef));
        assert_eq!(config.background.opacity, 0.75);
        assert_eq!(config.tabs.position, TabsPosition::Bottom);
        assert_eq!(config.upload.remote_dir, "C:\\Users\\me\\uploads");
        assert_eq!(config.upload.max_mb, 1);
        assert_eq!(config.keys.leader, "ctrl+a");
        assert_eq!(
            config.keys.bind.get("new-tab").map(String::as_str),
            Some("ctrl+t")
        );
        assert_eq!(
            config.keys.bind.get("detach").map(String::as_str),
            Some("leader q")
        );
    }

    #[test]
    fn config_empty_file_is_defaults() {
        assert_eq!(parse_ok(""), Config::default());
    }

    #[test]
    fn config_accepts_unc_and_posix_remote_dir() {
        assert_eq!(
            parse_ok("[upload]\nremote_dir = \"\\\\\\\\server\\\\share\\\\in\"\n")
                .upload
                .remote_dir,
            "\\\\server\\share\\in"
        );
        assert_eq!(
            parse_ok("[upload]\nremote_dir = \"/var/tmp/u\"\n")
                .upload
                .remote_dir,
            "/var/tmp/u"
        );
    }

    #[test]
    fn config_unknown_keys_rejected() {
        assert!(parse_err("bogus = 1\n").contains("unknown key 'bogus'"));
        assert!(
            parse_err("[chrome]\nenabled = true\nnope = 1\n").contains("unknown key 'chrome.nope'")
        );
        assert!(parse_err("[font]\nweight = 1\n").contains("unknown key 'font.weight'"));
        assert!(
            parse_err("[colors]\nhover = \"#000000\"\n").contains("unknown key 'colors.hover'")
        );
        assert!(
            parse_err("[background]\nimage = \"x\"\n").contains("unknown key 'background.image'")
        );
        assert!(parse_err("[tabs]\nstyle = \"x\"\n").contains("unknown key 'tabs.style'"));
        assert!(
            parse_err("[upload]\nlocal_dir = \"x\"\n").contains("unknown key 'upload.local_dir'")
        );
        assert!(parse_err("[keys]\nprefix = \"x\"\n").contains("unknown key 'keys.prefix'"));
        assert!(parse_err("[bogus]\nx = 1\n").contains("unknown key 'bogus'"));
    }

    #[test]
    fn config_wrong_types_rejected() {
        assert!(parse_err("chrome = true\n").contains("'chrome'"));
        assert!(parse_err("[chrome]\nenabled = \"yes\"\n").contains("'chrome.enabled'"));
        assert!(parse_err("[chrome]\npadding = \"8\"\n").contains("'chrome.padding'"));
        assert!(parse_err("[chrome]\npadding_top = \"8\"\n").contains("'chrome.padding_top'"));
        assert!(parse_err("[chrome]\npadding_right = 1.5\n").contains("'chrome.padding_right'"));
        assert!(parse_err("[font]\nfamily = 1\n").contains("'font.family'"));
        assert!(parse_err("[font]\nsize = \"13\"\n").contains("'font.size'"));
        assert!(parse_err("[font]\nfallback = \"x\"\n").contains("'font.fallback'"));
        assert!(parse_err("[font]\nfallback = [\"\"]\n").contains("'font.fallback'"));
        assert!(parse_err("[colors]\npalette = \"x\"\n").contains("'colors.palette'"));
        assert!(parse_err("[colors]\nforeground = 1\n").contains("'colors.foreground'"));
        assert!(parse_err("[background]\nopacity = \"1\"\n").contains("'background.opacity'"));
        assert!(parse_err("[tabs]\nposition = true\n").contains("'tabs.position'"));
        assert!(parse_err("[upload]\nremote_dir = 1\n").contains("'upload.remote_dir'"));
        assert!(parse_err("[upload]\nmax_mb = \"20\"\n").contains("'upload.max_mb'"));
        assert!(parse_err("shell = 1\n").contains("'shell'"));
        assert!(parse_err("keys = \"x\"\n").contains("'keys'"));
        assert!(parse_err("[keys]\nleader = 1\n").contains("'keys.leader'"));
        assert!(parse_err("[keys]\nbind = \"x\"\n").contains("'keys.bind'"));
        assert!(parse_err("[keys.bind]\nnew-tab = 1\n").contains("'keys.bind.new-tab'"));
    }

    #[test]
    fn config_rejects_out_of_range_padding() {
        assert!(parse_err("[chrome]\npadding = -1\n").contains("chrome.padding"));
        assert!(parse_err("[chrome]\npadding = 257\n").contains("chrome.padding"));
        assert!(parse_err("[chrome]\npadding_left = -1\n").contains("chrome.padding_left"));
        assert!(parse_err("[chrome]\npadding_bottom = 257\n").contains("chrome.padding_bottom"));
    }

    #[test]
    fn config_chrome_padding_directions_parse_and_roundtrip() {
        let config = parse_ok(
            "[chrome]\n\
             padding = 8\n\
             padding_top = 0\n\
             padding_left = 16\n",
        );
        assert_eq!(
            config.chrome.padding,
            ChromePadding {
                top: 0,
                right: 8,
                bottom: 8,
                left: 16,
            }
        );
        let serialized = toml::to_string(&config.to_table()).expect("serialize config table");
        assert!(!serialized.contains("padding = 8"));
        assert!(serialized.contains("padding_top = 0"));
        let reparsed = Config::parse(&serialized).expect("reparse directional padding");
        assert_eq!(reparsed.chrome.padding, config.chrome.padding);

        let directional_only = parse_ok("[chrome]\npadding_bottom = 5\n");
        assert_eq!(
            directional_only.chrome.padding,
            ChromePadding {
                top: 0,
                right: 0,
                bottom: 5,
                left: 0,
            }
        );
        let uniform = parse_ok("[chrome]\npadding = 8\n");
        let serialized = toml::to_string(&uniform.to_table()).expect("serialize uniform padding");
        assert!(serialized.contains("padding = 8"));
        assert_eq!(
            Config::parse(&serialized).unwrap().chrome.padding,
            ChromePadding::uniform(8)
        );
    }

    #[test]
    fn config_rejects_out_of_range_opacity() {
        assert!(parse_err("[background]\nopacity = -0.1\n").contains("opacity"));
        assert!(parse_err("[background]\nopacity = 1.1\n").contains("opacity"));
        assert!(parse_err("[background]\nopacity = nan\n").contains("opacity"));
        assert!(parse_err("[background]\nopacity = inf\n").contains("opacity"));
        assert_eq!(
            parse_ok("[background]\nopacity = 0.0\n").background.opacity,
            0.0
        );
        assert_eq!(
            parse_ok("[background]\nopacity = 1.0\n").background.opacity,
            1.0
        );
    }

    #[test]
    fn config_rejects_bad_font_size() {
        assert!(parse_err("[font]\nsize = 0.0\n").contains("font.size"));
        assert!(parse_err("[font]\nsize = -1.0\n").contains("font.size"));
        assert!(parse_err("[font]\nsize = nan\n").contains("font.size"));
        assert!(parse_err("[font]\nsize = inf\n").contains("font.size"));
        assert!(parse_err("[font]\nfamily = \"\"\n").contains("font.family"));
    }

    #[test]
    fn config_rejects_bad_colors() {
        assert!(parse_err("[colors]\nforeground = \"#12345\"\n").contains("colors.foreground"));
        assert!(parse_err("[colors]\nforeground = \"123456\"\n").contains("colors.foreground"));
        assert!(parse_err("[colors]\nforeground = \"#gggggg\"\n").contains("colors.foreground"));
        assert!(parse_err("[colors]\ncursor = \"#12345z\"\n").contains("colors.cursor"));
        assert!(parse_err("[colors]\nselection = 5\n").contains("colors.selection"));
        assert!(parse_err("[colors]\nbackground = \"red\"\n").contains("colors.background"));
        let short = "[colors]\npalette = [\"#000000\"]\n";
        assert!(parse_err(short).contains("16"));
        let bad = "[colors]\npalette = [\"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"#000000\", \"nope\"]\n";
        assert!(parse_err(bad).contains("colors.palette"));
        let upper = parse_ok("[colors]\nforeground = \"#ABCDEF\"\n");
        assert_eq!(upper.colors.foreground, Rgb::new(0xab, 0xcd, 0xef));
    }

    #[test]
    fn config_rejects_bad_tabs_position() {
        assert!(parse_err("[tabs]\nposition = \"left\"\n").contains("tabs.position"));
        assert!(parse_err("[tabs]\nposition = \"TOP\"\n").contains("tabs.position"));
    }

    #[test]
    fn config_rejects_bad_remote_dir() {
        assert!(parse_err("[upload]\nremote_dir = \"relative/path\"\n").contains("remote_dir"));
        assert!(parse_err("[upload]\nremote_dir = \"\"\n").contains("remote_dir"));
        assert!(parse_err("[upload]\nremote_dir = \"\\u0000\"\n").contains("remote_dir"));
        assert!(parse_err("[upload]\nremote_dir = \"C:relative\"\n").contains("remote_dir"));
        assert!(parse_err("[upload]\nremote_dir = \"\\\\\\\\\"\n").contains("remote_dir"));
    }

    #[test]
    fn config_upload_max_mb_boundaries() {
        assert!(parse_err("[upload]\nmax_mb = 0\n").contains("upload.max_mb"));
        assert!(parse_err("[upload]\nmax_mb = 4097\n").contains("upload.max_mb"));
        assert!(parse_err("[upload]\nmax_mb = -1\n").contains("upload.max_mb"));
        assert!(parse_err("[upload]\nmax_mb = 20.0\n").contains("upload.max_mb"));
        assert!(parse_err("[upload]\nmax_mb = 20.5\n").contains("upload.max_mb"));
        assert_eq!(parse_ok("[upload]\nmax_mb = 1\n").upload.max_mb, 1);
        assert_eq!(parse_ok("[upload]\nmax_mb = 20\n").upload.max_mb, 20);
        assert_eq!(parse_ok("[upload]\nmax_mb = 4096\n").upload.max_mb, 4096);
    }

    #[test]
    fn config_rejects_bad_shell() {
        assert!(parse_err("shell = \"\"\n").contains("shell"));
        assert!(parse_err("shell = \"a\\u0000b\"\n").contains("shell"));
        assert_eq!(
            parse_ok("shell = \"bash\"\n").shell.as_deref(),
            Some("bash")
        );
        assert_eq!(
            parse_ok("shell = \"/bin/zsh\"\n").shell.as_deref(),
            Some("/bin/zsh")
        );
    }

    #[test]
    fn config_parses_status_lua_and_unfocused_dim() {
        let config = parse_ok(
            r##"
            [colors]
            unfocused_dim = 0.6

            [status]
            left = "#{user}@#{host}"
            right = "#{git_branch}#{git_dirty} #{widget:clock}"

            [lua]
            enabled = false
            init = "init.lua"
            plugins_dir = "plugins"
        "##,
        );
        assert_eq!(config.colors.unfocused_dim, 0.6);
        assert_eq!(config.status.left, "#{user}@#{host}");
        assert_eq!(
            config.status.right,
            "#{git_branch}#{git_dirty} #{widget:clock}"
        );
        assert!(!config.lua.enabled);
        assert_eq!(config.lua.init.as_deref(), Some("init.lua"));
        assert_eq!(config.lua.plugins_dir.as_deref(), Some("plugins"));
        assert!(parse_err("[colors]\nunfocused_dim = 1.1\n").contains("unfocused_dim"));
        assert!(parse_err("[colors]\nunfocused_dim = -0.1\n").contains("unfocused_dim"));
        assert!(parse_err("[status]\nleft = \"a\\nb\"\n").contains("status.left"));
        assert!(parse_err("[status]\nright = 1\n").contains("status.right"));
        assert!(parse_err("[lua]\nenabled = \"yes\"\n").contains("lua.enabled"));
        assert!(parse_err("[lua]\ninit = \"\"\n").contains("lua.init"));
    }

    #[test]
    fn config_lua_init_overrides_and_validates_settings() {
        let dir = std::env::temp_dir().join(format!(
            "sodium-lua-config-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config_path = dir.join("config.toml");
        std::fs::write(
            &config_path,
            "[font]\nsize = 13.0\n[status]\nleft = \"old\"\n",
        )
        .expect("write config");
        std::fs::write(
            dir.join("init.lua"),
            r##"
            sodium.set("font.size", 18)
            sodium.set("status.left", "#{session}")
            sodium.set("keys.bind.new-tab", "leader t")
            sodium.command("noop", function() end)
        "##,
        )
        .expect("write init");
        let config = Config::load_from(&config_path).expect("lua config");
        assert_eq!(config.font.size, 18.0);
        assert_eq!(config.status.left, "#{session}");
        assert_eq!(
            config.keys.bind.get("new-tab").map(String::as_str),
            Some("leader t")
        );
        assert_eq!(config.source_dir.as_deref(), Some(dir.as_path()));

        std::fs::write(dir.join("init.lua"), "sodium.set(\"bogus\", true)")
            .expect("write bad init");
        let error = Config::load_from(&config_path).expect_err("unknown key");
        assert!(error.to_string().contains("unknown key"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_parses_pane_border_style_and_active_color() {
        let config = Config::parse(
            "[panes]\n\
             border_lines = \"double\"\n\
             active_border_color = \"#eb6f92\"\n",
        )
        .expect("border style config");
        assert_eq!(config.panes.border_lines, BorderLines::Double);
        assert_eq!(
            config.panes.active_border_color,
            Some(Rgb::new(0xeb, 0x6f, 0x92))
        );
        let serialized = toml::to_string(&config.to_table()).expect("serialize config table");
        let reparsed = Config::parse(&serialized).expect("reparse serialized config");
        assert_eq!(reparsed.panes.border_lines, BorderLines::Double);
        assert_eq!(
            reparsed.panes.active_border_color,
            Some(Rgb::new(0xeb, 0x6f, 0x92))
        );

        assert_eq!(
            Config::parse("[panes]\nborder_lines = \"single\"\n")
                .unwrap()
                .panes
                .border_lines,
            BorderLines::Single
        );
        assert!(parse_err("[panes]\nborder_lines = \"rounded\"\n").contains("panes.border_lines"));
        assert!(parse_err("[panes]\nborder_lines = 1\n").contains("panes.border_lines"));
        assert!(parse_err("[panes]\ncolor = \"#ffffff\"\n").contains("unknown key 'panes.color'"));
        assert!(
            parse_err("[panes]\nactive_border_color = \"red\"\n")
                .contains("panes.active_border_color")
        );
    }

    #[test]
    fn config_validates_status_and_tab_formats() {
        let config = Config::parse(
            "[tabs]\n\
             format = \"#[fg=#31748f]  #[fg=#c4a7e7]#{index}\"\n\
             current_format = \"#[fg=#ea9a97] #[fg=#ebbcba]#{title}\"\n\
             [status]\n\
             right = \"#[fg=#9ccfd8] #{user}\"\n",
        )
        .expect("styled formats");
        assert_eq!(
            config.tabs.format.as_deref(),
            Some("#[fg=#31748f]  #[fg=#c4a7e7]#{index}")
        );
        assert_eq!(
            config.tabs.current_format.as_deref(),
            Some("#[fg=#ea9a97] #[fg=#ebbcba]#{title}")
        );
        let serialized = toml::to_string(&config.to_table()).expect("serialize config table");
        let reparsed = Config::parse(&serialized).expect("reparse serialized config");
        assert_eq!(reparsed.tabs.format, config.tabs.format);
        assert_eq!(reparsed.tabs.current_format, config.tabs.current_format);

        assert!(parse_err("[status]\nright = \"#[fg=red] x\"\n").contains("style directive"));
        assert!(parse_err("[status]\nleft = \"#[bg=#000000] x\"\n").contains("style directive"));
        assert!(parse_err("[status]\nright = \"#[fg=#ffffff\"\n").contains("style directive"));
        assert!(parse_err("[tabs]\nformat = \"#[bg=#000000] x\"\n").contains("tabs.format"));
        assert!(parse_err("[tabs]\ncurrent_format = 1\n").contains("tabs.current_format"));
    }

    #[test]
    fn config_validates_tab_title_max_width() {
        assert_eq!(
            Config::default().tabs.max_title_width,
            DEFAULT_TITLE_MAX_WIDTH
        );
        let config = Config::parse("[tabs]\nmax_title_width = 16\n").expect("title width");
        assert_eq!(config.tabs.max_title_width, 16);
        let serialized = toml::to_string(&config.to_table()).expect("serialize config table");
        assert_eq!(Config::parse(&serialized).unwrap().tabs.max_title_width, 16);
        assert!(parse_err("[tabs]\nmax_title_width = 3\n").contains("tabs.max_title_width"));
        assert!(parse_err("[tabs]\nmax_title_width = 129\n").contains("tabs.max_title_width"));
        assert!(parse_err("[tabs]\nmax_title_width = \"16\"\n").contains("tabs.max_title_width"));
    }

    #[test]
    fn config_invalid_toml_is_error() {
        assert!(parse_err("not = [valid\n").contains("invalid TOML"));
    }

    #[test]
    fn config_read_error_is_reported() {
        let dir = std::env::temp_dir();
        let error = Config::load_from(&dir).expect_err("a directory is not readable");
        assert!(error.to_string().starts_with("config error: cannot read "));
    }

    #[test]
    fn config_path_resolution_table() {
        let vars = |pairs: &[(&str, &str)]| {
            let map: BTreeMap<String, String> = pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            move |key: &str| map.get(key).cloned()
        };

        let linux_xdg = config_path_with(
            Platform::Linux,
            vars(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home/u")]),
        );
        assert_eq!(linux_xdg, Some(PathBuf::from("/xdg/sodium/config.toml")));

        let linux_home = config_path_with(Platform::Linux, vars(&[("HOME", "/home/u")]));
        assert_eq!(
            linux_home,
            Some(PathBuf::from("/home/u/.config/sodium/config.toml"))
        );

        let linux_empty_xdg = config_path_with(
            Platform::Linux,
            vars(&[("XDG_CONFIG_HOME", ""), ("HOME", "/home/u")]),
        );
        assert_eq!(
            linux_empty_xdg,
            Some(PathBuf::from("/home/u/.config/sodium/config.toml"))
        );

        assert_eq!(config_path_with(Platform::Linux, vars(&[])), None);

        let mac = config_path_with(Platform::MacOs, vars(&[("HOME", "/Users/me")]));
        assert_eq!(
            mac,
            Some(PathBuf::from(
                "/Users/me/Library/Application Support/sodium/config.toml"
            ))
        );
        assert_eq!(config_path_with(Platform::MacOs, vars(&[])), None);

        let win = config_path_with(
            Platform::Windows,
            vars(&[("APPDATA", "C:\\Users\\me\\AppData\\Roaming")]),
        );
        assert_eq!(
            win,
            Some(
                PathBuf::from("C:\\Users\\me\\AppData\\Roaming")
                    .join("sodium")
                    .join("config.toml")
            )
        );
        assert_eq!(config_path_with(Platform::Windows, vars(&[])), None);
    }

    #[cfg(windows)]
    #[test]
    fn config_path_resolves_reparse_point_target() {
        let root =
            std::env::temp_dir().join(format!("sodium-reparse-{}-{}", std::process::id(), line!()));
        let target = root.join("target");
        let link = root.join("link");
        std::fs::create_dir_all(&target).expect("target dir");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("run mklink");
        assert!(status.success(), "mklink /J failed");
        assert_eq!(
            resolve_reparse_points(&link.join("config.toml")),
            target.join("config.toml")
        );
        assert_eq!(
            resolve_reparse_points(&target.join("config.toml")),
            target.join("config.toml")
        );
        std::fs::remove_dir(&link).expect("remove junction");
        std::fs::remove_dir_all(&root).expect("remove root");
    }
}

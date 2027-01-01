//! Configurable status row: tmux-like `#{token}` expansion with built-in git/user widgets and Lua widgets.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sodium_proto as proto;

use crate::config::{Config, DEFAULT_TITLE_MAX_WIDTH, StatusConfig, TabsConfig};
use crate::lua::LuaHost;

const GIT_CACHE_TTL: Duration = Duration::from_secs(1);
const MAX_WIDGET_CHARS: usize = 256;

/// One styled character of the cell-rendered status/tab row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyledChar {
    pub ch: char,
    pub fg: proto::Color,
}

/// Styled text made of single-width cells for the status/tab row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyledText {
    cells: Vec<StyledChar>,
}

impl StyledText {
    pub fn plain(text: &str) -> Self {
        let mut styled = Self::default();
        styled.push_str(text, proto::Color::Default);
        styled
    }

    pub fn push(&mut self, ch: char, fg: proto::Color) {
        self.cells.push(StyledChar { ch, fg });
    }

    pub fn push_str(&mut self, text: &str, fg: proto::Color) {
        for ch in text.chars() {
            self.push(ch, fg);
        }
    }

    pub fn cells(&self) -> &[StyledChar] {
        &self.cells
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn text(&self) -> String {
        self.cells.iter().map(|cell| cell.ch).collect()
    }

    fn truncate(&mut self, max_chars: usize) {
        self.cells.truncate(max_chars);
    }
}

impl std::fmt::Display for StyledText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}

impl PartialEq<&str> for StyledText {
    fn eq(&self, other: &&str) -> bool {
        self.text() == *other
    }
}

impl StyledText {
    pub fn ends_with(&self, suffix: &str) -> bool {
        self.text().ends_with(suffix)
    }
}

/// One cell-rendered status row's resolved left/right text and custom tab segments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusLine {
    pub left: StyledText,
    pub right: StyledText,
    /// Styled tab segments; empty keeps the legacy `N:title` tab renderer.
    pub tabs: Vec<StyledText>,
    /// Maximum rendered title width in cells, including trailing `...`.
    pub max_title_width: usize,
}

impl Default for StatusLine {
    fn default() -> Self {
        Self {
            left: StyledText::default(),
            right: StyledText::default(),
            tabs: Vec::new(),
            max_title_width: DEFAULT_TITLE_MAX_WIDTH,
        }
    }
}

/// Inputs available to status tokens and Lua widgets for the focused pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusContext {
    pub session: String,
    pub tab_index: u16,
    pub tab_title: String,
    pub cwd: Option<PathBuf>,
    pub user: String,
    pub host: String,
}

impl StatusContext {
    pub fn tab_label(&self) -> String {
        if self.tab_title.is_empty() {
            self.tab_index.to_string()
        } else {
            format!("{}:{}", self.tab_index, self.tab_title)
        }
    }

    pub fn cwd_str(&self) -> String {
        self.cwd
            .as_deref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| "-".to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GitInfo {
    branch: Option<String>,
    dirty: bool,
}

#[derive(Debug, Clone)]
struct GitCacheEntry {
    at: Instant,
    info: GitInfo,
}

/// Shared status renderer owned by `SessionManager` and every session.
pub struct StatusEngine {
    config: StatusConfig,
    tabs: TabsConfig,
    lua: Option<LuaHost>,
    git_cache: Mutex<HashMap<PathBuf, GitCacheEntry>>,
}

impl StatusEngine {
    pub fn from_config(config: &Config) -> Result<Arc<Self>, String> {
        let lua = if config.lua.enabled && config.source_dir.is_some() {
            Some(LuaHost::load(config).map_err(|error| error.to_string())?)
        } else {
            None
        };
        Ok(Arc::new(Self {
            config: config.status.clone(),
            tabs: config.tabs.clone(),
            lua,
            git_cache: Mutex::new(HashMap::new()),
        }))
    }

    pub fn default_engine() -> Arc<Self> {
        Arc::new(Self {
            config: StatusConfig::default(),
            tabs: TabsConfig::default(),
            lua: None,
            git_cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn config(&self) -> &StatusConfig {
        &self.config
    }

    pub fn render(&self, ctx: &StatusContext) -> StatusLine {
        self.render_with_tabs(ctx, &[])
    }

    pub fn render_with_tabs(&self, ctx: &StatusContext, titles: &[String]) -> StatusLine {
        let left = self.expand(&self.config.left, ctx);
        let right = self.expand(&self.config.right, ctx);
        let tabs = self.render_tab_segments(ctx, titles);
        StatusLine {
            left,
            right,
            tabs,
            max_title_width: self.tabs.max_title_width,
        }
    }

    fn render_tab_segments(&self, ctx: &StatusContext, titles: &[String]) -> Vec<StyledText> {
        let inactive = self.tabs.format.as_deref();
        let current = self.tabs.current_format.as_deref();
        if inactive.is_none() && current.is_none() {
            return Vec::new();
        }
        let active = usize::from(ctx.tab_index.saturating_sub(1));
        let mut segments = Vec::with_capacity(titles.len());
        for (index, title) in titles.iter().enumerate() {
            let template = if index == active {
                current.or(inactive)
            } else {
                inactive.or(current)
            }
            .unwrap_or("");
            let mut tab_ctx = ctx.clone();
            tab_ctx.tab_index = (index + 1) as u16;
            tab_ctx.tab_title = title.clone();
            segments.push(self.expand(template, &tab_ctx));
        }
        segments
    }

    fn expand(&self, template: &str, ctx: &StatusContext) -> StyledText {
        let mut out = StyledText::default();
        let mut fg = proto::Color::Default;
        let mut rest = template;
        while let Some(ch) = rest.chars().next() {
            if let Some(after) = rest.strip_prefix("#[")
                && let Some(end) = after.find(']')
                && let Some(color) = parse_fg_directive(&after[..end])
            {
                fg = color;
                rest = &after[end + 1..];
                continue;
            }
            if let Some(after) = rest.strip_prefix("#{")
                && let Some(end) = after.find('}')
            {
                let value = self.token_value(after[..end].trim(), ctx);
                for token_ch in value.chars() {
                    let clean = if token_ch.is_control() { ' ' } else { token_ch };
                    out.push(clean, fg);
                }
                rest = &after[end + 1..];
                continue;
            }
            let clean = if ch.is_control() { ' ' } else { ch };
            out.push(clean, fg);
            rest = &rest[ch.len_utf8()..];
        }
        out.truncate(1024);
        out
    }

    fn token_value(&self, spec: &str, ctx: &StatusContext) -> String {
        let (token, filter) = match spec.split_once('|') {
            Some((token, filter)) => (token.trim(), Some(filter.trim())),
            None => (spec, None),
        };
        let raw = match token {
            "session" => sanitize_line(&ctx.session, 256),
            "tab" => sanitize_line(&ctx.tab_label(), 256),
            "tab_index" | "index" => ctx.tab_index.to_string(),
            "tab_title" | "title" => {
                if ctx.tab_title.is_empty() {
                    ctx.tab_index.to_string()
                } else {
                    sanitize_line(&ctx.tab_title, 256)
                }
            }
            "user" => sanitize_line(&ctx.user, 128),
            "host" => sanitize_line(&ctx.host, 128),
            "cwd" => sanitize_line(&ctx.cwd_str(), 1024),
            "git_branch" => self
                .git_info(ctx.cwd.as_deref())
                .and_then(|info| info.branch)
                .map(|branch| sanitize_line(&branch, 128))
                .unwrap_or_else(|| "-".to_string()),
            "git_status" => {
                let Some(info) = self.git_info(ctx.cwd.as_deref()) else {
                    return "-".to_string();
                };
                if info.branch.is_none() {
                    "-".to_string()
                } else if info.dirty {
                    "dirty".to_string()
                } else {
                    "clean".to_string()
                }
            }
            "git_dirty" => match self.git_info(ctx.cwd.as_deref()) {
                Some(info) if info.dirty => "*".to_string(),
                _ => String::new(),
            },
            other => {
                if let Some(name) = other
                    .strip_prefix("widget:")
                    .or_else(|| other.strip_prefix("lua:"))
                {
                    self.widget(name, ctx)
                } else {
                    String::new()
                }
            }
        };
        let value = apply_filter(raw, filter);
        if matches!(token, "tab_title" | "title") && !ctx.tab_title.is_empty() {
            truncate_title(&value, self.tabs.max_title_width)
        } else {
            value
        }
    }

    fn widget(&self, name: &str, ctx: &StatusContext) -> String {
        let Some(lua) = &self.lua else {
            return String::new();
        };
        match lua.call_widget(name, ctx) {
            Ok(text) => sanitize_line(&text, MAX_WIDGET_CHARS),
            Err(error) => {
                eprintln!("warning: {error}");
                String::new()
            }
        }
    }

    fn git_info(&self, cwd: Option<&Path>) -> Option<GitInfo> {
        let cwd = cwd?;
        let now = Instant::now();
        {
            if let Ok(cache) = self.git_cache.lock()
                && let Some(entry) = cache.get(cwd)
                && now.duration_since(entry.at) < GIT_CACHE_TTL
            {
                return Some(entry.info.clone());
            }
        }
        let info = run_git_status(cwd);
        if let Ok(mut cache) = self.git_cache.lock() {
            cache.insert(
                cwd.to_path_buf(),
                GitCacheEntry {
                    at: now,
                    info: info.clone(),
                },
            );
        }
        Some(info)
    }

    /// Run a registered Lua plugin command for `name`.
    pub fn lua_has_command(&self, name: &str) -> bool {
        self.lua.as_ref().is_some_and(|lua| lua.has_command(name))
    }

    pub fn lua_command(
        &self,
        name: &str,
        args: &[String],
        ctx: &StatusContext,
    ) -> Result<Option<String>, String> {
        let Some(lua) = &self.lua else {
            return Err(format!("unknown command '{name}'"));
        };
        lua.call_command(name, args, ctx)
            .map_err(|error| error.to_string())
    }
}

fn run_git_status(cwd: &Path) -> GitInfo {
    let output = Command::new("git")
        .arg("--no-pager")
        .arg("-C")
        .arg(cwd)
        .args(["status", "--porcelain=v1", "-b", "--untracked-files=normal"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output();
    let Ok(output) = output else {
        return GitInfo {
            branch: None,
            dirty: false,
        };
    };
    if !output.status.success() {
        return GitInfo {
            branch: None,
            dirty: false,
        };
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines();
    let branch = lines.next().and_then(parse_branch);
    let dirty = lines.any(|line| !line.trim().is_empty());
    GitInfo { branch, dirty }
}

fn parse_branch(header: &str) -> Option<String> {
    let rest = header.strip_prefix("## ")?;
    if let Some(rest) = rest.strip_prefix("No commits yet on ") {
        return rest.split_whitespace().next().map(str::to_string);
    }
    if rest.starts_with("HEAD (no branch)") {
        return Some("HEAD".to_string());
    }
    let branch = rest.split("...").next().unwrap_or(rest).trim();
    if branch.is_empty() {
        None
    } else {
        Some(branch.to_string())
    }
}

/// Bound a rendered title to at most `max_chars` cells, adding `...` when truncated.
pub(crate) fn truncate_title(value: &str, max_chars: usize) -> String {
    if max_chars <= 3 {
        return value.chars().take(max_chars).collect();
    }
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let keep = max_chars - 3;
    let mut out: String = value.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn apply_filter(value: String, filter: Option<&str>) -> String {
    let Some(filter) = filter else {
        return value;
    };
    if let Some(count) = filter
        .strip_prefix("head")
        .and_then(|rest| rest.parse::<usize>().ok())
    {
        let mut chars = value.chars();
        let prefix: String = chars.by_ref().take(count).collect();
        return if chars.next().is_some() {
            format!("{prefix}...")
        } else {
            value
        };
    }
    if let Some(count) = filter
        .strip_prefix("tail")
        .and_then(|rest| rest.parse::<usize>().ok())
    {
        let chars: Vec<char> = value.chars().collect();
        if chars.len() > count {
            let keep = count.saturating_sub(3);
            let mut out = String::from("...");
            out.extend(chars[chars.len() - keep..].iter());
            return out;
        }
        return value;
    }
    value
}

fn parse_fg_directive(directive: &str) -> Option<proto::Color> {
    let value = directive.strip_prefix("fg=")?;
    if value.eq_ignore_ascii_case("default") {
        return Some(proto::Color::Default);
    }
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(proto::Color::Rgb(r, g, b))
}

/// Validate `#[fg=#rrggbb]` / `#[fg=default]` directives in a status/tab template.
pub(crate) fn validate_style_directives(template: &str) -> Result<(), String> {
    let mut rest = template;
    while let Some(start) = rest.find("#[") {
        let after = &rest[start + 2..];
        let end = after
            .find(']')
            .ok_or_else(|| "has an unterminated style directive".to_string())?;
        let directive = &after[..end];
        if parse_fg_directive(directive).is_none() {
            return Err(format!(
                "has invalid style directive '#[{directive}]' (expected fg=#rrggbb or fg=default)"
            ));
        }
        rest = &after[end + 1..];
    }
    Ok(())
}

fn sanitize_line(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if out.chars().count() >= max_chars {
            break;
        }
        out.push(if ch.is_control() { ' ' } else { ch });
    }
    out
}

/// Current user name from the environment.
pub fn current_user() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "user".to_string())
}

/// Current host name from the environment.
pub fn current_host() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "host".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> StatusContext {
        StatusContext {
            session: "work".to_string(),
            tab_index: 2,
            tab_title: "build".to_string(),
            cwd: None,
            user: "alice".to_string(),
            host: "box".to_string(),
        }
    }

    #[test]
    fn expands_builtins_and_unknown_tokens() {
        let engine = StatusEngine {
            config: StatusConfig {
                left: "#{user}@#{host} #{session} #{tab}".to_string(),
                right: "x#{nope}y".to_string(),
            },
            tabs: TabsConfig::default(),
            lua: None,
            git_cache: Mutex::new(HashMap::new()),
        };
        let line = engine.render(&context());
        assert_eq!(line.left, "alice@box work 2:build");
        assert_eq!(line.right, "xy");
        assert_eq!(context().tab_label(), "2:build");
    }

    #[test]
    fn parses_git_branch_headers() {
        assert_eq!(
            parse_branch("## main...origin/main"),
            Some("main".to_string())
        );
        assert_eq!(
            parse_branch("## HEAD (no branch)"),
            Some("HEAD".to_string())
        );
        assert_eq!(
            parse_branch("## No commits yet on trunk"),
            Some("trunk".to_string())
        );
        assert_eq!(parse_branch("?? file"), None);
    }

    #[test]
    fn reads_git_branch_and_dirty_status_from_pane_cwd() {
        let dir = std::env::temp_dir().join(format!(
            "sodium-git-status-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .expect("git command")
        };
        assert!(git(&["init", "-q"]).success());
        assert!(git(&["config", "user.email", "test@example.com"]).success());
        assert!(git(&["config", "user.name", "Test"]).success());
        std::fs::write(dir.join("file.txt"), "one").expect("write");
        assert!(git(&["add", "file.txt"]).success());
        assert!(git(&["commit", "-q", "-m", "init"]).success());

        let engine = StatusEngine {
            config: StatusConfig {
                left: String::new(),
                right: "#{git_branch} #{git_status} #{git_dirty}".to_string(),
            },
            tabs: TabsConfig::default(),
            lua: None,
            git_cache: Mutex::new(HashMap::new()),
        };
        let mut ctx = context();
        ctx.cwd = Some(dir.clone());
        let line = engine.render(&ctx);
        assert!(line.right.ends_with(" clean "), "{}", line.right);
        assert_ne!(line.right, "- - ");

        std::fs::write(dir.join("untracked.txt"), "two").expect("write untracked");
        let engine = StatusEngine {
            config: StatusConfig {
                left: String::new(),
                right: "#{git_branch} #{git_status} #{git_dirty}".to_string(),
            },
            tabs: TabsConfig::default(),
            lua: None,
            git_cache: Mutex::new(HashMap::new()),
        };
        let line = engine.render(&ctx);
        assert!(line.right.ends_with(" dirty *"), "{}", line.right);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expands_styled_status_directives_filters_and_tab_formats() {
        let engine = StatusEngine {
            config: StatusConfig {
                left: String::new(),
                right: "#[fg=#9ccfd8]  #[fg=#eb6f92] #{user}#[fg=#e0def4] / #[fg=#f6c177]#{host} #[fg=#ea9a97] #[fg=#e0def4]#{cwd|tail15}".to_string(),
            },
            tabs: TabsConfig {
                position: crate::config::TabsPosition::Top,
                format: Some(
                    "#[fg=#31748f]  #[fg=#c4a7e7]#{index}#[fg=#6e6a86] #{title|head5}"
                        .to_string(),
                ),
                current_format: Some(
                    "#[fg=#31748f]  #[fg=#ea9a97]#[fg=#ebbcba] #{title}".to_string(),
                ),
                max_title_width: DEFAULT_TITLE_MAX_WIDTH,
            },
            lua: None,
            git_cache: Mutex::new(HashMap::new()),
        };
        let mut ctx = context();
        ctx.tab_title = "shell".to_string();
        ctx.cwd = Some(PathBuf::from(r"C:\Users\Processor"));
        let titles = vec![
            "PowerShell 7.6.11".to_string(),
            "shell".to_string(),
            "build".to_string(),
        ];
        let line = engine.render_with_tabs(&ctx, &titles);
        assert_eq!(line.right, "   alice / box  ...rs\\Processor");
        let color_text = |line: &StyledText, color: proto::Color| -> String {
            line.cells()
                .iter()
                .filter(|cell| cell.fg == color)
                .map(|cell| cell.ch)
                .collect()
        };
        assert_eq!(
            color_text(&line.right, proto::Color::Rgb(0xeb, 0x6f, 0x92)),
            " alice"
        );
        assert_eq!(
            color_text(&line.left, proto::Color::Rgb(0xeb, 0x6f, 0x92)),
            ""
        );
        assert_eq!(line.tabs.len(), 3);
        assert_eq!(line.tabs[0], "  1 Power...");
        assert_eq!(line.tabs[1], "   shell");
        assert_eq!(line.tabs[2], "  3 build");
        assert_eq!(
            color_text(&line.tabs[0], proto::Color::Rgb(0x31, 0x74, 0x8f)),
            "  "
        );
        assert_eq!(
            color_text(&line.tabs[1], proto::Color::Rgb(0xeb, 0xbc, 0xba)),
            " shell"
        );
        assert_eq!(
            color_text(&line.tabs[1], proto::Color::Rgb(0xea, 0x9a, 0x97)),
            ""
        );
    }

    #[test]
    fn caps_tab_title_width_with_ellipsis() {
        let tabs = TabsConfig {
            max_title_width: 12,
            format: Some("#{title|head5}".to_string()),
            current_format: Some("#{title}".to_string()),
            ..TabsConfig::default()
        };
        let engine = StatusEngine {
            config: StatusConfig::default(),
            tabs: tabs.clone(),
            lua: None,
            git_cache: Mutex::new(HashMap::new()),
        };
        let mut ctx = context();
        ctx.tab_index = 1;
        ctx.tab_title = "Microsoft.PowerShell_profile.ps1".to_string();
        let titles = vec![
            "Microsoft.PowerShell_profile.ps1".to_string(),
            "abcdefghijklmnop".to_string(),
        ];
        let line = engine.render_with_tabs(&ctx, &titles);
        assert_eq!(line.tabs[0], "Microsoft...");
        assert_eq!(line.tabs[1], "abcde...");

        let engine = StatusEngine {
            config: StatusConfig::default(),
            tabs: TabsConfig {
                max_title_width: 6,
                ..tabs
            },
            lua: None,
            git_cache: Mutex::new(HashMap::new()),
        };
        let line = engine.render_with_tabs(&ctx, &titles);
        assert_eq!(line.tabs[1], "abc...");
    }

    #[test]
    fn validates_style_directives() {
        assert!(validate_style_directives("#[fg=#eb6f92] x #[fg=default]").is_ok());
        assert!(validate_style_directives("#[fg=red]").is_err());
        assert!(validate_style_directives("#[bg=#000000]").is_err());
        assert!(validate_style_directives("#[fg=#eb6f92").is_err());
    }

    #[test]
    fn sanitizes_control_characters_and_caps_length() {
        assert_eq!(sanitize_line("a\nb\tc", 100), "a b c");
        assert_eq!(sanitize_line(&"x".repeat(20), 5).chars().count(), 5);
    }
}

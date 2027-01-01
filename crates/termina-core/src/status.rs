//! Configurable status row: tmux-like `#{token}` expansion with built-in git/user widgets and Lua widgets.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{Config, StatusConfig};
use crate::lua::LuaHost;

const GIT_CACHE_TTL: Duration = Duration::from_secs(1);
const MAX_WIDGET_CHARS: usize = 256;

/// One cell-rendered status row's resolved left and right strings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusLine {
    pub left: String,
    pub right: String,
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
            lua,
            git_cache: Mutex::new(HashMap::new()),
        }))
    }

    pub fn default_engine() -> Arc<Self> {
        Arc::new(Self {
            config: StatusConfig::default(),
            lua: None,
            git_cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn config(&self) -> &StatusConfig {
        &self.config
    }

    pub fn render(&self, ctx: &StatusContext) -> StatusLine {
        let left = self.expand(&self.config.left, ctx);
        let right = self.expand(&self.config.right, ctx);
        StatusLine { left, right }
    }

    fn expand(&self, template: &str, ctx: &StatusContext) -> String {
        let mut out = String::new();
        let mut rest = template;
        while let Some(start) = rest.find("#{") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = after.find('}') else {
                out.push_str(&rest[start..]);
                break;
            };
            let token = after[..end].trim();
            out.push_str(&self.token(token, ctx));
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        sanitize_line(&out, 1024)
    }

    fn token(&self, token: &str, ctx: &StatusContext) -> String {
        match token {
            "session" => sanitize_line(&ctx.session, 256),
            "tab" => sanitize_line(&ctx.tab_label(), 256),
            "tab_index" => ctx.tab_index.to_string(),
            "tab_title" => sanitize_line(&ctx.tab_title, 256),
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
            "termina-git-status-{}-{}",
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
            lua: None,
            git_cache: Mutex::new(HashMap::new()),
        };
        let line = engine.render(&ctx);
        assert!(line.right.ends_with(" dirty *"), "{}", line.right);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_control_characters_and_caps_length() {
        assert_eq!(sanitize_line("a\nb\tc", 100), "a b c");
        assert_eq!(sanitize_line(&"x".repeat(20), 5).chars().count(), 5);
    }
}

//! Shell resolution (R36–R39).

use std::fmt;
use std::path::{Path, PathBuf};

pub const NO_USABLE_SHELL: &str = "no usable shell found";
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// Shell resolution failed because no candidate exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellError;

impl fmt::Display for ShellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(NO_USABLE_SHELL)
    }
}

impl std::error::Error for ShellError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellPlatform {
    Unix,
    Windows,
}

impl ShellPlatform {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            ShellPlatform::Windows
        } else {
            ShellPlatform::Unix
        }
    }
}

/// The process environment values that affect shell lookup.
#[derive(Debug, Clone, Copy, Default)]
pub struct ShellLookup<'a> {
    pub platform: ShellPlatform,
    pub path: Option<&'a str>,
    pub shell_env: Option<&'a str>,
    pub comspec: Option<&'a str>,
    pub system_root: Option<&'a str>,
    pub pathext: Option<&'a str>,
}

impl Default for ShellPlatform {
    fn default() -> Self {
        Self::current()
    }
}

/// A resolved shell executable and the optional fallback warning for stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedShell {
    pub path: PathBuf,
    pub warning: Option<String>,
}

/// Whether `path` is an executable file on the compiled target.
// cfg(unix): executable bit check uses Unix permissions.
#[cfg(unix)]
pub fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        Err(_) => false,
    }
}

/// Whether `path` is an existing file on Windows (executability is by PATHEXT).
// cfg(windows): Windows has no executable bit; existence plus PATHEXT decides.
#[cfg(windows)]
pub fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file())
        .unwrap_or(false)
}

#[cfg(not(any(unix, windows)))]
pub fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file())
        .unwrap_or(false)
}

/// Resolve the shell to launch from the current environment and filesystem.
pub fn resolve(configured: Option<&str>) -> Result<ResolvedShell, ShellError> {
    let path = std::env::var("PATH").ok();
    let shell_env = std::env::var("SHELL").ok();
    let comspec = std::env::var("COMSPEC").ok();
    let system_root = std::env::var("SystemRoot").ok();
    let pathext = std::env::var("PATHEXT").ok();
    let lookup = ShellLookup {
        platform: ShellPlatform::current(),
        path: path.as_deref(),
        shell_env: shell_env.as_deref(),
        comspec: comspec.as_deref(),
        system_root: system_root.as_deref(),
        pathext: pathext.as_deref(),
    };
    resolve_with(configured, &lookup, &is_executable_file)
}

/// Resolve the shell using injected environment values and an executability probe.
pub fn resolve_with<F>(
    configured: Option<&str>,
    lookup: &ShellLookup<'_>,
    is_executable: &F,
) -> Result<ResolvedShell, ShellError>
where
    F: Fn(&Path) -> bool + ?Sized,
{
    if let Some(value) = configured {
        if let Some(path) = resolve_candidate(value, lookup, is_executable) {
            return Ok(ResolvedShell {
                path,
                warning: None,
            });
        }
        if let Some(path) = fallback_shell(lookup, is_executable) {
            return Ok(ResolvedShell {
                warning: Some(format!(
                    "warning: configured shell '{value}' not found; using '{}'",
                    path.display()
                )),
                path,
            });
        }
        return Err(ShellError);
    }
    fallback_shell(lookup, is_executable)
        .map(|path| ResolvedShell {
            path,
            warning: None,
        })
        .ok_or(ShellError)
}

fn fallback_shell<F>(lookup: &ShellLookup<'_>, is_executable: &F) -> Option<PathBuf>
where
    F: Fn(&Path) -> bool + ?Sized,
{
    match lookup.platform {
        ShellPlatform::Unix => {
            if let Some(shell) = lookup.shell_env
                && let Some(path) = resolve_candidate(shell, lookup, is_executable)
            {
                return Some(path);
            }
            for name in ["sh", "bash", "zsh", "fish"] {
                if let Some(path) = search_path(name, lookup, is_executable) {
                    return Some(path);
                }
            }
            let fallback = PathBuf::from("/bin/sh");
            is_executable(&fallback).then_some(fallback)
        }
        ShellPlatform::Windows => {
            for name in ["pwsh.exe", "powershell.exe", "cmd.exe"] {
                if let Some(path) = search_path(name, lookup, is_executable) {
                    return Some(path);
                }
            }
            if let Some(comspec) = lookup.comspec
                && let Some(path) = resolve_candidate(comspec, lookup, is_executable)
            {
                return Some(path);
            }
            let root = lookup.system_root?;
            let fallback =
                PathBuf::from(join_path(ShellPlatform::Windows, root, "System32\\cmd.exe"));
            is_executable(&fallback).then_some(fallback)
        }
    }
}

fn resolve_candidate<F>(value: &str, lookup: &ShellLookup<'_>, is_executable: &F) -> Option<PathBuf>
where
    F: Fn(&Path) -> bool + ?Sized,
{
    if value.is_empty() {
        return None;
    }
    if value.contains('/') || value.contains('\\') {
        let path = PathBuf::from(value);
        resolve_path_candidate(&path, lookup, is_executable)
    } else {
        search_path(value, lookup, is_executable)
    }
}

fn resolve_path_candidate<F>(
    path: &Path,
    lookup: &ShellLookup<'_>,
    is_executable: &F,
) -> Option<PathBuf>
where
    F: Fn(&Path) -> bool + ?Sized,
{
    if is_executable(path) {
        return Some(path.to_path_buf());
    }
    if lookup.platform == ShellPlatform::Windows && path.extension().is_none() {
        for extension in path_extensions(lookup) {
            let mut name = path.as_os_str().to_os_string();
            name.push(&extension);
            let candidate = PathBuf::from(name);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn search_path<F>(name: &str, lookup: &ShellLookup<'_>, is_executable: &F) -> Option<PathBuf>
where
    F: Fn(&Path) -> bool + ?Sized,
{
    let path_var = lookup.path.unwrap_or("");
    let separator = match lookup.platform {
        ShellPlatform::Unix => ':',
        ShellPlatform::Windows => ';',
    };
    for directory in path_var.split(separator).filter(|dir| !dir.is_empty()) {
        let candidate = PathBuf::from(join_path(lookup.platform, directory, name));
        if let Some(found) = resolve_path_candidate(&candidate, lookup, is_executable) {
            return Some(found);
        }
    }
    None
}

fn join_path(platform: ShellPlatform, directory: &str, name: &str) -> String {
    let separator = match platform {
        ShellPlatform::Unix => '/',
        ShellPlatform::Windows => '\\',
    };
    let trimmed = directory.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        format!("{separator}{name}")
    } else {
        format!("{trimmed}{separator}{name}")
    }
}

fn path_extensions(lookup: &ShellLookup<'_>) -> Vec<String> {
    let raw = lookup.pathext.unwrap_or(DEFAULT_PATHEXT);
    let mut extensions: Vec<String> = raw
        .split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(str::to_string)
        .collect();
    if extensions.is_empty() {
        extensions = DEFAULT_PATHEXT.split(';').map(str::to_string).collect();
    }
    extensions
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn lookup<'a>(platform: ShellPlatform) -> ShellLookup<'a> {
        ShellLookup {
            platform,
            ..ShellLookup::default()
        }
    }

    fn exists_set(paths: &[&str]) -> impl Fn(&Path) -> bool {
        let set: HashSet<String> = paths.iter().map(|path| path.to_string()).collect();
        move |path: &Path| set.contains(&path.to_string_lossy().replace('\\', "/"))
    }

    #[test]
    fn configured_path_is_used() {
        let mut env = lookup(ShellPlatform::Unix);
        env.path = Some("/usr/bin:/bin");
        let is_exec = exists_set(&["/opt/myshell"]);
        let resolved = resolve_with(Some("/opt/myshell"), &env, &is_exec).expect("resolved");
        assert_eq!(resolved.path, PathBuf::from("/opt/myshell"));
        assert_eq!(resolved.warning, None);
    }

    #[test]
    fn configured_bare_name_searches_path() {
        let mut env = lookup(ShellPlatform::Unix);
        env.path = Some("/usr/local/bin:/usr/bin");
        env.shell_env = Some("/bin/zsh");
        let is_exec = exists_set(&["/usr/local/bin/fish", "/bin/zsh"]);
        let resolved = resolve_with(Some("fish"), &env, &is_exec).expect("resolved");
        assert_eq!(resolved.path, PathBuf::from("/usr/local/bin/fish"));
        assert_eq!(resolved.warning, None);
    }

    #[test]
    fn missing_configured_shell_falls_back_with_warning() {
        let mut env = lookup(ShellPlatform::Unix);
        env.path = Some("/usr/bin");
        env.shell_env = Some("/bin/zsh");
        let is_exec = exists_set(&["/bin/zsh"]);
        let resolved = resolve_with(Some("/missing/shell"), &env, &is_exec).expect("fallback");
        assert_eq!(resolved.path, PathBuf::from("/bin/zsh"));
        let warning = resolved.warning.expect("warning");
        assert_eq!(
            warning,
            "warning: configured shell '/missing/shell' not found; using '/bin/zsh'"
        );
    }

    #[test]
    fn unset_shell_uses_unix_fallback_order() {
        let mut env = lookup(ShellPlatform::Unix);
        env.path = Some("/usr/bin:/bin");

        let is_exec = exists_set(&["/usr/bin/sh", "/usr/bin/bash", "/bin/zsh", "/bin/sh"]);
        let resolved = resolve_with(None, &env, &is_exec).expect("sh first");
        assert_eq!(resolved.path, PathBuf::from("/usr/bin/sh"));
        assert_eq!(resolved.warning, None);

        let is_exec = exists_set(&["/usr/bin/bash", "/bin/zsh", "/bin/sh"]);
        let resolved = resolve_with(None, &env, &is_exec).expect("sh still beats bash");
        assert_eq!(resolved.path, PathBuf::from("/bin/sh"));

        let is_exec = exists_set(&["/usr/bin/bash", "/bin/zsh"]);
        let resolved = resolve_with(None, &env, &is_exec).expect("bash second");
        assert_eq!(resolved.path, PathBuf::from("/usr/bin/bash"));

        let is_exec = exists_set(&["/bin/zsh"]);
        let resolved = resolve_with(None, &env, &is_exec).expect("zsh third");
        assert_eq!(resolved.path, PathBuf::from("/bin/zsh"));

        let is_exec = exists_set(&["/usr/bin/fish"]);
        let resolved = resolve_with(None, &env, &is_exec).expect("fish");
        assert_eq!(resolved.path, PathBuf::from("/usr/bin/fish"));

        let mut no_path = env;
        no_path.path = None;
        let is_exec = exists_set(&["/bin/sh"]);
        let resolved = resolve_with(None, &no_path, &is_exec).expect("/bin/sh final");
        assert_eq!(resolved.path, PathBuf::from("/bin/sh"));

        let is_exec = exists_set(&[]);
        assert_eq!(resolve_with(None, &env, &is_exec), Err(ShellError));
        assert_eq!(
            resolve_with(None, &env, &is_exec).unwrap_err().to_string(),
            "no usable shell found"
        );
    }

    #[test]
    fn unix_shell_env_is_used_before_path_order() {
        let mut env = lookup(ShellPlatform::Unix);
        env.path = Some("/usr/bin:/bin");
        env.shell_env = Some("/custom/shell");
        let is_exec = exists_set(&["/custom/shell", "/usr/bin/sh", "/bin/sh"]);
        let resolved = resolve_with(None, &env, &is_exec).expect("resolved");
        assert_eq!(resolved.path, PathBuf::from("/custom/shell"));

        env.shell_env = Some("/missing/shell");
        let resolved = resolve_with(None, &env, &is_exec).expect("fallback");
        assert_eq!(resolved.path, PathBuf::from("/usr/bin/sh"));
    }

    #[test]
    fn unset_shell_uses_windows_fallback_order() {
        let mut env = lookup(ShellPlatform::Windows);
        env.path = Some("C:\\Windows\\System32;C:\\Program Files\\PowerShell\\7");
        env.pathext = Some(".COM;.EXE;.BAT;.CMD");
        env.comspec = Some("C:\\Windows\\System32\\cmd.exe");

        let is_exec = exists_set(&[
            "C:/Program Files/PowerShell/7/pwsh.exe",
            "C:/Windows/System32/cmd.exe",
        ]);
        let resolved = resolve_with(None, &env, &is_exec).expect("pwsh");
        assert_eq!(
            resolved.path,
            PathBuf::from("C:\\Program Files\\PowerShell\\7\\pwsh.exe")
        );

        let is_exec = exists_set(&[
            "C:/Windows/System32/powershell.exe",
            "C:/Windows/System32/cmd.exe",
        ]);
        let resolved = resolve_with(None, &env, &is_exec).expect("powershell");
        assert_eq!(
            resolved.path,
            PathBuf::from("C:\\Windows\\System32\\powershell.exe")
        );

        let is_exec = exists_set(&["C:/Windows/System32/cmd.exe"]);
        let resolved = resolve_with(None, &env, &is_exec).expect("cmd");
        assert_eq!(
            resolved.path,
            PathBuf::from("C:\\Windows\\System32\\cmd.exe")
        );

        let mut with_comspec = env;
        with_comspec.path = None;
        with_comspec.comspec = Some("C:\\Windows\\System32\\cmd.exe");
        let is_exec = exists_set(&["C:/Windows/System32/cmd.exe"]);
        let resolved = resolve_with(None, &with_comspec, &is_exec).expect("comspec");
        assert_eq!(
            resolved.path,
            PathBuf::from("C:\\Windows\\System32\\cmd.exe")
        );
    }

    #[test]
    fn windows_pathext_and_system_root_fallback() {
        let mut env = lookup(ShellPlatform::Windows);
        env.path = Some("C:\\Tools");
        env.pathext = Some(".exe;.cmd");
        let is_exec = exists_set(&["C:/Tools/myshell.cmd"]);
        let resolved = resolve_with(Some("myshell"), &env, &is_exec).expect("pathext");
        assert_eq!(resolved.path, PathBuf::from("C:\\Tools\\myshell.cmd"));

        let env = ShellLookup {
            platform: ShellPlatform::Windows,
            path: Some(""),
            system_root: Some("C:\\Windows"),
            ..ShellLookup::default()
        };
        let is_exec = exists_set(&["C:/Windows/System32/cmd.exe"]);
        let resolved = resolve_with(None, &env, &is_exec).expect("system root fallback");
        assert_eq!(
            resolved.path,
            PathBuf::from("C:\\Windows\\System32\\cmd.exe")
        );
    }

    #[test]
    fn windows_missing_configured_uses_fallback_and_warns() {
        let env = ShellLookup {
            platform: ShellPlatform::Windows,
            path: Some("C:\\Windows\\System32"),
            system_root: Some("C:\\Windows"),
            ..ShellLookup::default()
        };
        let is_exec = exists_set(&["C:/Windows/System32/cmd.exe"]);
        let resolved =
            resolve_with(Some("C:\\missing\\shell.exe"), &env, &is_exec).expect("fallback");
        assert_eq!(
            resolved.path,
            PathBuf::from("C:\\Windows\\System32\\cmd.exe")
        );
        assert!(resolved.warning.unwrap().contains("C:\\missing\\shell.exe"));
    }

    #[test]
    fn no_candidates_fails_for_both_platforms() {
        let env = lookup(ShellPlatform::Unix);
        let is_exec = exists_set(&[]);
        assert_eq!(resolve_with(None, &env, &is_exec), Err(ShellError));
        assert_eq!(
            resolve_with(Some("missing"), &env, &is_exec),
            Err(ShellError)
        );

        let env = lookup(ShellPlatform::Windows);
        assert_eq!(resolve_with(None, &env, &is_exec), Err(ShellError));
        assert_eq!(
            resolve_with(Some("missing"), &env, &is_exec),
            Err(ShellError)
        );
    }

    #[test]
    fn real_resolution_finds_a_shell() {
        let resolved = resolve(None).expect("a usable shell exists in the test environment");
        assert!(is_executable_file(&resolved.path));
    }
}

//! End-to-end CLI lifecycle tests against the real `sodium` and `sodiumd` binaries.

#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Output};
#[cfg(unix)]
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

struct TestEnv {
    dir: PathBuf,
    vars: Vec<(String, String)>,
}

fn test_env(tag: &str) -> TestEnv {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "sodium-cli-it-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let appdata = dir.join("appdata");
    let home = dir.join("home");
    let xdg_config = dir.join("xdg-config");
    let xdg_runtime = dir.join("xdg-runtime");
    for path in [&appdata, &home, &xdg_config, &xdg_runtime] {
        std::fs::create_dir_all(path).expect("env dir");
    }
    let user = format!("sodium-it-{}", nanos);
    let vars = vec![
        ("APPDATA".to_string(), appdata.to_string_lossy().to_string()),
        ("HOME".to_string(), home.to_string_lossy().to_string()),
        (
            "XDG_CONFIG_HOME".to_string(),
            xdg_config.to_string_lossy().to_string(),
        ),
        (
            "XDG_RUNTIME_DIR".to_string(),
            xdg_runtime.to_string_lossy().to_string(),
        ),
        ("USERNAME".to_string(), user),
    ];
    TestEnv { dir, vars }
}

impl TestEnv {
    fn appdata_config(&self) -> PathBuf {
        self.dir.join("appdata").join("sodium").join("config.toml")
    }

    fn xdg_config(&self) -> PathBuf {
        self.dir
            .join("xdg-config")
            .join("sodium")
            .join("config.toml")
    }

    #[cfg(unix)]
    fn socket_path(&self) -> PathBuf {
        #[cfg(unix)]
        {
            self.dir
                .join("xdg-runtime")
                .join("sodium")
                .join("daemon.sock")
        }
        #[cfg(windows)]
        {
            PathBuf::new()
        }
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn sodium(env: &TestEnv, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sodium"));
    command.args(args);
    for (key, value) in &env.vars {
        command.env(key, value);
    }
    command.output().expect("run sodium")
}

fn ok(env: &TestEnv, args: &[&str]) -> String {
    let output = sodium(env, args);
    assert!(
        output.status.success(),
        "sodium {args:?} failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[cfg(unix)]
fn wait_until_removed(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while path.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!path.exists(), "expected {} to be removed", path.display());
}

#[test]
fn headless_lifecycle_auto_starts_and_stops_daemon() {
    let env = test_env("lifecycle");
    assert_eq!(ok(&env, &["session", "list"]), "");
    let session = format!("it{}", std::process::id());
    assert_eq!(ok(&env, &["session", "new", &session]), "");
    assert_eq!(ok(&env, &["session", "list"]), format!("{session}\t1\t0\n"));
    assert_eq!(ok(&env, &["tab", "new", &session]), "2\t2\n");
    assert_eq!(
        ok(&env, &["tab", "list", &session]),
        "1\tinactive\t1\n2\tactive\t1\n"
    );
    assert_eq!(ok(&env, &["pane", "new", &session]), "3\n");
    assert_eq!(ok(&env, &["pane", "resize", &session, "left", "3"]), "");
    assert_eq!(ok(&env, &["pane", "swap", &session, "up"]), "");
    let panes = ok(&env, &["pane", "list", &session]);
    let lines: Vec<&str> = panes.lines().collect();
    assert_eq!(lines.len(), 3, "{panes}");
    assert!(lines.iter().any(|line| line.starts_with("1\t1\tfocused\t")));
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("2\t2\tunfocused\t"))
    );
    assert!(lines.iter().any(|line| line.starts_with("3\t2\tfocused\t")));
    let _ = ok(&env, &["pane", "capture", &session, "--lines", "1"]);
    assert_eq!(ok(&env, &["session", "kill", &session]), "");
    #[cfg(unix)]
    wait_until_removed(&env.socket_path(), Duration::from_secs(5));
}

#[test]
fn help_lists_cli_commands_and_ignores_invalid_config() {
    let env = test_env("help");
    for path in [env.appdata_config(), env.xdg_config()] {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("config dir");
        }
        std::fs::write(&path, "unknown_key = true\n").expect("config file");
    }
    let help = sodium(&env, &["--help"]);
    assert!(help.status.success(), "{help:?}");
    assert!(help.stderr.is_empty(), "{help:?}");
    let stdout = String::from_utf8_lossy(&help.stdout);
    for expected in [
        "sodium session",
        "sodium tab",
        "sodium pane",
        "pane new-floating",
        "pane zoom",
        "sodium command",
        "--help",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected:?} in:\n{stdout}"
        );
    }
    let pane = sodium(&env, &["pane", "--help"]);
    assert!(pane.status.success(), "{pane:?}");
    let pane_stdout = String::from_utf8_lossy(&pane.stdout);
    assert!(pane_stdout.contains("new-floating"));
    assert!(pane_stdout.contains("capture"));
    assert!(pane_stdout.contains("--lines"));
    let short = sodium(&env, &["-h"]);
    assert!(short.status.success(), "{short:?}");
    assert!(!short.stdout.is_empty());
}

#[test]
fn invalid_config_exits_two_without_starting_daemon() {
    let env = test_env("config");
    let content = "unknown_key = true\n";
    for path in [env.appdata_config(), env.xdg_config()] {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("config dir");
        }
        std::fs::write(&path, content).expect("config file");
    }
    let output = sodium(&env, &["session", "list"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("config error:"), "{stderr}");
    assert!(output.stdout.is_empty());
    #[cfg(unix)]
    assert!(
        !env.socket_path().exists(),
        "config error must not spawn daemon"
    );
}

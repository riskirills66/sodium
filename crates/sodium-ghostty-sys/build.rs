//! Builds the pinned libghostty-vt C library from the vendored Ghostty source with the pinned Zig.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn read_pin(manifest_dir: &Path) -> BTreeMap<String, String> {
    let path = manifest_dir.join("LIBGHOSTTY_PIN");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let mut values = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("malformed LIBGHOSTTY_PIN line: {line}"));
        values.insert(key.trim().to_string(), value.trim().to_string());
    }
    values
}

fn pin_value(pin: &BTreeMap<String, String>, key: &str) -> String {
    pin.get(key)
        .cloned()
        .unwrap_or_else(|| panic!("LIBGHOSTTY_PIN is missing '{key}'"))
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=LIBGHOSTTY_PIN");

    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"),
    );
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let pin = read_pin(&manifest_dir);
    let zig_version = pin_value(&pin, "zig_version");
    let ghostty_commit = pin_value(&pin, "ghostty_commit");

    let vendor = manifest_dir.join("vendor").join("ghostty");
    if !vendor.join("build.zig").is_file() {
        panic!(
            "pinned libghostty source is missing at {}; initialize the git submodule",
            vendor.display()
        );
    }
    if vendor.join(".git").exists() {
        let output = Command::new("git")
            .arg("-C")
            .arg(&vendor)
            .args(["rev-parse", "HEAD"])
            .output()
            .expect("failed to run git to verify the libghostty checkout");
        if !output.status.success() {
            panic!(
                "failed to verify libghostty checkout: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let found = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if found != ghostty_commit {
            panic!("libghostty checkout is {found}, but LIBGHOSTTY_PIN requires {ghostty_commit}");
        }
    }

    let zig = std::env::var_os("ZIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("zig"));
    let version_output = Command::new(&zig)
        .arg("version")
        .output()
        .unwrap_or_else(|error| {
            panic!(
                "failed to run Zig ({}) required to build libghostty: {error}",
                zig.display()
            )
        });
    if !version_output.status.success() {
        panic!(
            "failed to run Zig ({}): {}",
            zig.display(),
            String::from_utf8_lossy(&version_output.stderr).trim()
        );
    }
    let installed = String::from_utf8_lossy(&version_output.stdout)
        .trim()
        .to_string();
    if installed != zig_version {
        panic!("libghostty requires Zig {zig_version} (LIBGHOSTTY_PIN), found Zig {installed}");
    }

    let prefix = out_dir.join("ghostty");
    let cache_dir = out_dir.join("zig-cache");
    let status = Command::new(&zig)
        .current_dir(&vendor)
        .arg("build")
        .arg("-Demit-lib-vt=true")
        .arg("-Doptimize=ReleaseFast")
        .arg("--prefix")
        .arg(&prefix)
        .arg("--cache-dir")
        .arg(&cache_dir)
        .status()
        .unwrap_or_else(|error| panic!("failed to run Zig build for libghostty: {error}"));
    if !status.success() {
        panic!(
            "libghostty build failed with status {status}; libghostty is mandatory and cannot be skipped"
        );
    }

    let lib_dir = prefix.join("lib");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let library = if windows {
        lib_dir.join("ghostty-vt-static.lib")
    } else {
        lib_dir.join("libghostty-vt.a")
    };
    if !library.is_file() {
        panic!("libghostty build did not produce {}", library.display());
    }
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    if windows {
        println!("cargo:rustc-link-lib=static=ghostty-vt-static");
        println!("cargo:rustc-link-lib=kernel32");
        println!("cargo:rustc-link-lib=ntdll");
    } else {
        println!("cargo:rustc-link-lib=static=ghostty-vt");
    }
}

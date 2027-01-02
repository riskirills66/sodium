//! Embed Windows `VERSIONINFO` resources in the sodium executables.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const COMPANY: &str = "sodium";
const PRODUCT: &str = "sodium";
const COPYRIGHT: &str = "Copyright (c) 2027 Rizki Nasution";
const HOMEPAGE: &str = "https://github.com/riskirills66/sodium";

struct BinarySpec {
    bin: &'static str,
    internal: &'static str,
    description: &'static str,
}

const BINARIES: &[BinarySpec] = &[
    BinarySpec {
        bin: "sodium",
        internal: "sodium",
        description: "sodium terminal multiplexer",
    },
    BinarySpec {
        bin: "sodium-gui",
        internal: "sodium-gui",
        description: "sodium native window",
    },
    BinarySpec {
        bin: "sodiumd",
        internal: "sodiumd",
        description: "sodium daemon",
    },
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=RC");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        println!("cargo:warning=skipping Windows version resources for non-MSVC target");
        return;
    }
    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let numeric = numeric_version(&version);
    let (rc, includes) =
        find_rc().expect("Windows SDK rc.exe not found; set RC to the Resource Compiler path");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    for spec in BINARIES {
        let source = out_dir.join(format!("{}.rc", spec.bin));
        let resource = out_dir.join(format!("{}.res", spec.bin));
        fs::write(&source, version_resource(spec, &version, numeric))
            .unwrap_or_else(|error| panic!("write {}: {error}", source.display()));
        let mut command = Command::new(&rc);
        command.arg("/nologo");
        for include in &includes {
            command.arg("/I").arg(include);
        }
        command.arg("/fo").arg(&resource).arg(&source);
        let output = command
            .output()
            .unwrap_or_else(|error| panic!("run {}: {error}", rc.display()));
        if !output.status.success() {
            panic!(
                "rc.exe failed for {}: {}\n{}",
                spec.bin,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        println!(
            "cargo:rustc-link-arg-bin={}={}",
            spec.bin,
            resource.display()
        );
    }
}

fn numeric_version(version: &str) -> [u32; 4] {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = [0u32; 4];
    for (slot, part) in parts.iter_mut().zip(core.split('.')) {
        *slot = part.parse().unwrap_or(0);
    }
    parts
}

fn version_resource(spec: &BinarySpec, version: &str, numeric: [u32; 4]) -> String {
    let original = format!("{}.exe", spec.bin);
    let [major, minor, patch, build] = numeric;
    format!(
        "#include <winver.h>\n\n\
1 VERSIONINFO\n\
FILEVERSION {major},{minor},{patch},{build}\n\
PRODUCTVERSION {major},{minor},{patch},{build}\n\
FILEFLAGSMASK 0x3fL\n\
FILEFLAGS 0x0L\n\
FILEOS VOS_NT_WINDOWS32\n\
FILETYPE VFT_APP\n\
FILESUBTYPE 0x0L\n\
BEGIN\n\
  BLOCK \"StringFileInfo\"\n\
  BEGIN\n\
    BLOCK \"040904b0\"\n\
    BEGIN\n\
      VALUE \"CompanyName\", \"{COMPANY}\\0\"\n\
      VALUE \"FileDescription\", \"{description}\\0\"\n\
      VALUE \"FileVersion\", \"{version}\\0\"\n\
      VALUE \"InternalName\", \"{internal}\\0\"\n\
      VALUE \"LegalCopyright\", \"{COPYRIGHT}\\0\"\n\
      VALUE \"OriginalFilename\", \"{original}\\0\"\n\
      VALUE \"ProductName\", \"{PRODUCT}\\0\"\n\
      VALUE \"ProductVersion\", \"{version}\\0\"\n\
      VALUE \"Comments\", \"{HOMEPAGE}\\0\"\n\
    END\n\
  END\n\
  BLOCK \"VarFileInfo\"\n\
  BEGIN\n\
    VALUE \"Translation\", 0x409, 1200\n\
  END\n\
END\n",
        description = spec.description,
        internal = spec.internal,
    )
}

fn find_rc() -> Option<(PathBuf, Vec<PathBuf>)> {
    if let Some(rc) = env::var_os("RC") {
        let path = PathBuf::from(rc);
        let includes = window_sdk_includes_for(&path).unwrap_or_else(scan_sdk_includes);
        return Some((path, includes));
    }
    if let Some(rc) = find_on_path() {
        let includes = window_sdk_includes_for(&rc).unwrap_or_else(scan_sdk_includes);
        return Some((rc, includes));
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    };
    for root in sdk_roots() {
        let bin = root.join("bin");
        let mut versions = read_dirs(&bin);
        versions.reverse();
        for version in versions {
            for candidate_arch in [arch, "x64", "x86"] {
                let candidate = bin.join(&version).join(candidate_arch).join("rc.exe");
                if candidate.is_file() {
                    let mut includes = Vec::new();
                    let include_root = root.join("Include");
                    let exact = include_root.join(&version);
                    for sub in ["um", "shared"] {
                        let path = exact.join(sub);
                        if path.is_dir() {
                            includes.push(path);
                        }
                    }
                    if includes.is_empty() {
                        includes = scan_sdk_includes_for(&root);
                    }
                    return Some((candidate, includes));
                }
            }
        }
    }
    None
}

fn find_on_path() -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|dir| dir.join("rc.exe"))
        .find(|candidate| candidate.is_file())
}

fn sdk_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for variable in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = env::var_os(variable) {
            let root = PathBuf::from(base).join("Windows Kits").join("10");
            if root.is_dir() {
                roots.push(root);
            }
        }
    }
    if let Some(base) = env::var_os("WindowsSdkDir") {
        let base = PathBuf::from(base);
        let root = if base.join("Include").is_dir() {
            base
        } else {
            base.join("10")
        };
        if root.is_dir() && !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

fn window_sdk_includes_for(rc: &Path) -> Option<Vec<PathBuf>> {
    if let Some(include) = env::var_os("INCLUDE") {
        let paths: Vec<PathBuf> = env::split_paths(&include)
            .filter(|path| path.is_dir())
            .collect();
        if !paths.is_empty() {
            return Some(paths);
        }
    }
    // ...\Windows Kits\10\bin\<version>\<arch>\rc.exe
    let version_dir = rc.parent()?.parent()?;
    let root = version_dir.parent()?.parent()?;
    let mut includes = Vec::new();
    let include_root = root.join("Include").join(version_dir.file_name()?);
    for sub in ["um", "shared"] {
        let path = include_root.join(sub);
        if path.is_dir() {
            includes.push(path);
        }
    }
    (!includes.is_empty()).then_some(includes)
}

fn scan_sdk_includes() -> Vec<PathBuf> {
    for root in sdk_roots() {
        let includes = scan_sdk_includes_for(&root);
        if !includes.is_empty() {
            return includes;
        }
    }
    Vec::new()
}

fn scan_sdk_includes_for(root: &Path) -> Vec<PathBuf> {
    let include_root = root.join("Include");
    let mut versions = read_dirs(&include_root);
    versions.reverse();
    for version in versions {
        let mut includes = Vec::new();
        for sub in ["um", "shared"] {
            let path = include_root.join(&version).join(sub);
            if path.is_dir() {
                includes.push(path);
            }
        }
        if !includes.is_empty() {
            return includes;
        }
    }
    Vec::new()
}

fn read_dirs(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

//! Remote upload sink: streaming temp file, limits, digest, safe names, quoting and injection
//! (R21–R25, R34, R80, R84).

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::config::UploadConfig;

pub const BYTES_PER_MB: u64 = 1_048_576;
pub const MAX_STEM_BYTES: usize = 100;
pub const MAX_EXTENSION_BYTES: usize = 32;
const TEMP_RETRY_LIMIT: u64 = 1024;

/// A failed upload. `TooLarge` uses the visible `upload too large` string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadError {
    TooLarge,
    Failed(String),
}

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UploadError::TooLarge => f.write_str("upload too large"),
            UploadError::Failed(detail) => write!(f, "upload failed: {detail}"),
        }
    }
}

impl std::error::Error for UploadError {}

/// Shell quoting families for paths injected into a terminal (R22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellFamily {
    Posix,
    Fish,
    PowerShell,
    Cmd,
}

/// Classify a resolved shell executable by its file name. Unknown shells use POSIX quoting.
pub fn shell_family_for(shell: &Path) -> ShellFamily {
    let name = shell
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    match stem {
        "fish" => ShellFamily::Fish,
        "pwsh" | "powershell" => ShellFamily::PowerShell,
        "cmd" => ShellFamily::Cmd,
        _ => ShellFamily::Posix,
    }
}

/// Quote a remote path for the resolved shell family (R22).
pub fn quote_path(family: ShellFamily, path: &Path) -> String {
    let text = path.to_string_lossy();
    match family {
        ShellFamily::Posix => format!("'{}'", text.replace('\'', "'\\''")),
        ShellFamily::Fish => format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'")),
        ShellFamily::PowerShell => format!("'{}'", text.replace('\'', "''")),
        ShellFamily::Cmd => format!("\"{text}\""),
    }
}

/// Encode the quoted path, wrapped in bracketed paste markers only when the pane enabled them.
pub fn injection_bytes(family: ShellFamily, path: &Path, bracketed_paste: bool) -> Vec<u8> {
    wrap_paste(quote_path(family, path).as_bytes(), bracketed_paste)
}

/// Encode one or more quoted local paths, separated by spaces and wrapped when bracketed paste
/// is enabled for the active pane.
pub fn injection_paths_bytes(
    family: ShellFamily,
    paths: &[PathBuf],
    bracketed_paste: bool,
) -> Vec<u8> {
    let quoted = paths
        .iter()
        .map(|path| quote_path(family, path))
        .collect::<Vec<_>>()
        .join(" ");
    wrap_paste(quoted.as_bytes(), bracketed_paste)
}

fn wrap_paste(content: &[u8], bracketed_paste: bool) -> Vec<u8> {
    if bracketed_paste {
        let mut bytes = Vec::with_capacity(
            crate::keymap::BRACKETED_PASTE_START.len()
                + content.len()
                + crate::keymap::BRACKETED_PASTE_END.len(),
        );
        bytes.extend_from_slice(crate::keymap::BRACKETED_PASTE_START);
        bytes.extend_from_slice(content);
        bytes.extend_from_slice(crate::keymap::BRACKETED_PASTE_END);
        bytes
    } else {
        content.to_vec()
    }
}

/// Sanitize a client-provided name to one safe file name inside the upload directory (R25).
pub fn sanitize_upload_name(name: &str) -> String {
    let normalized = name.replace('\\', "/");
    let component = normalized.rsplit('/').next().unwrap_or("");
    let cleaned: String = component
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "upload".to_string();
    }
    let (stem, extension) = split_name(&cleaned);
    let stem = truncate_utf8(&stem, MAX_STEM_BYTES);
    let stem = if stem.is_empty() {
        "upload".to_string()
    } else {
        stem
    };
    match extension {
        Some(extension) => {
            let extension = truncate_utf8(&extension, MAX_EXTENSION_BYTES);
            if extension.is_empty() {
                stem
            } else {
                format!("{stem}.{extension}")
            }
        }
        None => stem,
    }
}

fn split_name(name: &str) -> (String, Option<String>) {
    match name.rfind('.') {
        Some(index) if index > 0 && index + 1 < name.len() => (
            name[..index].to_string(),
            Some(name[index + 1..].to_string()),
        ),
        _ => (name.to_string(), None),
    }
}

fn candidate_name(base: &str, suffix: u64) -> String {
    if suffix == 0 {
        return base.to_string();
    }
    let (stem, extension) = split_name(base);
    match extension {
        Some(extension) => format!("{stem}-{suffix}.{extension}"),
        None => format!("{stem}-{suffix}"),
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Create an exclusive temp file in `dir`, retrying on collisions without overwriting (R84).
pub fn create_exclusive_temp(dir: &Path, seed: u64) -> std::io::Result<(File, PathBuf)> {
    for attempt in 0..TEMP_RETRY_LIMIT {
        let token = seed.wrapping_add(attempt);
        let path = dir.join(format!(".sodium-upload-{token:x}"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not create an exclusive upload temp file",
    ))
}

struct ActiveUpload {
    id: u32,
    name: String,
    temp_path: PathBuf,
    file: Option<File>,
    hasher: Sha256,
    expected_sha256: [u8; 32],
    declared_len: u64,
    received: u64,
}

/// A completed upload ready for path injection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedUpload {
    pub id: u32,
    pub remote_path: PathBuf,
    pub len: u64,
}

/// Streaming upload receiver: one sequential upload at a time.
pub struct UploadSink {
    remote_dir: PathBuf,
    max_bytes: u64,
    active: Option<ActiveUpload>,
    temp_seed: u64,
}

impl UploadSink {
    pub fn new(config: &UploadConfig) -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0)
            ^ (u64::from(std::process::id()) << 32);
        Self {
            remote_dir: PathBuf::from(&config.remote_dir),
            max_bytes: u64::from(config.max_mb) * BYTES_PER_MB,
            active: None,
            temp_seed: seed,
        }
    }

    /// Re-read daemon upload settings before a new upload starts.
    pub fn reconfigure(&mut self, config: &UploadConfig) {
        self.remote_dir = PathBuf::from(&config.remote_dir);
        self.max_bytes = u64::from(config.max_mb) * BYTES_PER_MB;
    }

    pub fn remote_dir(&self) -> &Path {
        &self.remote_dir
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// The active upload's temp file path, for diagnostics and tests.
    pub fn temp_path(&self) -> Option<&Path> {
        self.active
            .as_ref()
            .map(|active| active.temp_path.as_path())
    }

    /// Accept an `UploadStart` frame and create the exclusive temp file.
    pub fn start(
        &mut self,
        id: u32,
        name: &str,
        sha256: [u8; 32],
        len: u64,
    ) -> Result<(), UploadError> {
        if self.active.is_some() {
            return Err(UploadError::Failed(
                "another upload is already in progress".to_string(),
            ));
        }
        if len > self.max_bytes {
            return Err(UploadError::TooLarge);
        }
        std::fs::create_dir_all(&self.remote_dir)
            .map_err(|error| UploadError::Failed(format!("upload directory: {error}")))?;
        let (file, temp_path) = create_exclusive_temp(&self.remote_dir, self.temp_seed)
            .map_err(|error| UploadError::Failed(format!("temp file: {error}")))?;
        self.temp_seed = self.temp_seed.wrapping_add(TEMP_RETRY_LIMIT);
        self.active = Some(ActiveUpload {
            id,
            name: name.to_string(),
            temp_path,
            file: Some(file),
            hasher: Sha256::new(),
            expected_sha256: sha256,
            declared_len: len,
            received: 0,
        });
        Ok(())
    }

    /// Accept an `UploadChunk` frame, enforcing the byte cap before writing more.
    pub fn chunk(&mut self, id: u32, bytes: &[u8]) -> Result<(), UploadError> {
        let (new_received, fits_max, fits_declared) = match self.active.as_ref() {
            None => return Err(UploadError::Failed("no active upload".to_string())),
            Some(active) if active.id != id => {
                return Err(UploadError::Failed("upload id mismatch".to_string()));
            }
            Some(active) => {
                let new_received = active.received.saturating_add(bytes.len() as u64);
                (
                    new_received,
                    new_received <= self.max_bytes,
                    new_received <= active.declared_len,
                )
            }
        };
        if !fits_max {
            self.abort();
            return Err(UploadError::TooLarge);
        }
        if !fits_declared {
            self.abort();
            return Err(UploadError::Failed(
                "received bytes exceed declared length".to_string(),
            ));
        }
        let write_result = match self.active.as_mut().and_then(|active| active.file.as_mut()) {
            Some(file) => file.write_all(bytes),
            None => Err(std::io::Error::other("upload temp file is closed")),
        };
        if let Err(error) = write_result {
            self.abort();
            return Err(UploadError::Failed(format!("write failed: {error}")));
        }
        if let Some(active) = self.active.as_mut() {
            active.hasher.update(bytes);
            active.received = new_received;
        }
        Ok(())
    }

    /// Accept an `UploadEnd` frame, verify length/digest and reserve the final name.
    pub fn finish(&mut self, id: u32) -> Result<FinishedUpload, UploadError> {
        match self.active.as_ref() {
            None => return Err(UploadError::Failed("no active upload".to_string())),
            Some(active) if active.id != id => {
                return Err(UploadError::Failed("upload id mismatch".to_string()));
            }
            Some(_) => {}
        }
        let mut active = self.active.take().expect("active upload checked above");

        if let Some(file) = active.file.as_mut()
            && let Err(error) = file.flush()
        {
            drop(active.file.take());
            let _ = std::fs::remove_file(&active.temp_path);
            return Err(UploadError::Failed(format!("flush failed: {error}")));
        }
        drop(active.file.take());

        if active.received != active.declared_len {
            let _ = std::fs::remove_file(&active.temp_path);
            return Err(UploadError::Failed(format!(
                "size mismatch: expected {}, got {}",
                active.declared_len, active.received
            )));
        }
        let digest: [u8; 32] = active.hasher.finalize().into();
        if digest != active.expected_sha256 {
            let _ = std::fs::remove_file(&active.temp_path);
            return Err(UploadError::Failed("digest mismatch".to_string()));
        }
        let base = sanitize_upload_name(&active.name);
        match reserve_final(&self.remote_dir, &active.temp_path, &base) {
            Ok(remote_path) => Ok(FinishedUpload {
                id,
                remote_path,
                len: active.received,
            }),
            Err(detail) => {
                let _ = std::fs::remove_file(&active.temp_path);
                Err(UploadError::Failed(detail))
            }
        }
    }

    /// Abort the active upload and unlink its temp file.
    pub fn abort(&mut self) {
        if let Some(mut active) = self.active.take() {
            drop(active.file.take());
            let _ = std::fs::remove_file(&active.temp_path);
        }
    }
}

impl Drop for UploadSink {
    fn drop(&mut self) {
        self.abort();
    }
}

fn reserve_final(remote_dir: &Path, temp_path: &Path, base: &str) -> Result<PathBuf, String> {
    let mut suffix = 0u64;
    loop {
        let name = candidate_name(base, suffix);
        let final_path = remote_dir.join(&name);
        match std::fs::hard_link(temp_path, &final_path) {
            Ok(()) => {
                let _ = std::fs::remove_file(temp_path);
                return Ok(final_path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                suffix += 1;
                continue;
            }
            Err(_) => {
                let mut output = match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&final_path)
                {
                    Ok(file) => file,
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        suffix += 1;
                        continue;
                    }
                    Err(error) => {
                        return Err(format!(
                            "could not reserve '{}': {error}",
                            final_path.display()
                        ));
                    }
                };
                if let Err(error) = copy_file(temp_path, &mut output) {
                    drop(output);
                    let _ = std::fs::remove_file(&final_path);
                    return Err(format!("copy failed: {error}"));
                }
                let _ = std::fs::remove_file(temp_path);
                return Ok(final_path);
            }
        }
    }
}

fn copy_file(source: &Path, output: &mut File) -> std::io::Result<()> {
    let mut input = File::open(source)?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        output.write_all(&buffer[..count])?;
    }
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::UploadConfig;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let index = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "sodium-upload-test-{}-{label}-{index}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create test dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn config(remote_dir: &Path, max_mb: u32) -> UploadConfig {
        UploadConfig {
            remote_dir: remote_dir.to_string_lossy().to_string(),
            max_mb,
        }
    }

    fn digest(bytes: &[u8]) -> [u8; 32] {
        Sha256::digest(bytes).into()
    }

    fn dir_entries(path: &Path) -> Vec<String> {
        let mut entries: Vec<String> = std::fs::read_dir(path)
            .expect("read dir")
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        entries.sort();
        entries
    }

    fn no_temp_files(path: &Path) {
        for entry in dir_entries(path) {
            assert!(
                !entry.starts_with(".sodium-upload-"),
                "temp file left behind: {entry}"
            );
        }
    }

    fn upload_bytes(
        sink: &mut UploadSink,
        id: u32,
        name: &str,
        bytes: &[u8],
    ) -> Result<FinishedUpload, UploadError> {
        sink.start(id, name, digest(bytes), bytes.len() as u64)?;
        for chunk in bytes.chunks(7) {
            sink.chunk(id, chunk)?;
        }
        sink.finish(id)
    }

    #[test]
    fn upload_sanitizes_names_to_one_safe_component() {
        assert_eq!(sanitize_upload_name("report.txt"), "report.txt");
        assert_eq!(sanitize_upload_name("dir/sub/file.txt"), "file.txt");
        assert_eq!(sanitize_upload_name("..\\..\\evil.sh"), "evil.sh");
        assert_eq!(sanitize_upload_name("/etc/passwd"), "passwd");
        assert_eq!(sanitize_upload_name("dir/"), "upload");
        assert_eq!(sanitize_upload_name("."), "upload");
        assert_eq!(sanitize_upload_name(".."), "upload");
        assert_eq!(sanitize_upload_name(""), "upload");
        assert_eq!(sanitize_upload_name("a\x00b\nc\rd\x7f.txt"), "abcd.txt");
        assert_eq!(sanitize_upload_name("archive.tar.gz"), "archive.tar.gz");
        assert_eq!(sanitize_upload_name(".bashrc"), ".bashrc");

        let long_stem = "\u{e9}".repeat(80);
        let long_ext = "\u{1f642}".repeat(20);
        let long_name = format!("{long_stem}.{long_ext}");
        let sanitized = sanitize_upload_name(&long_name);
        assert!(sanitized.len() <= MAX_STEM_BYTES + 1 + MAX_EXTENSION_BYTES);
        let (stem, ext) = split_name(&sanitized);
        assert!(stem.len() <= MAX_STEM_BYTES);
        assert!(!stem.is_empty() && stem.len() % 2 == 0);
        let ext = ext.expect("extension kept");
        assert!(ext.len() <= MAX_EXTENSION_BYTES);
        assert!(!ext.is_empty());
    }

    #[test]
    fn local_path_paste_quotes_every_path_and_wraps_once() {
        let paths = vec![
            PathBuf::from("C:\\Temp\\a b.txt"),
            PathBuf::from("C:\\Temp\\it's.txt"),
        ];
        assert_eq!(
            injection_paths_bytes(ShellFamily::PowerShell, &paths, false),
            b"'C:\\Temp\\a b.txt' 'C:\\Temp\\it''s.txt'".to_vec()
        );
        assert_eq!(
            injection_paths_bytes(ShellFamily::PowerShell, &paths, true),
            b"\x1b[200~'C:\\Temp\\a b.txt' 'C:\\Temp\\it''s.txt'\x1b[201~".to_vec()
        );
        let posix = vec![PathBuf::from("/tmp/a b"), PathBuf::from("/tmp/c'd")];
        assert_eq!(
            injection_paths_bytes(ShellFamily::Posix, &posix, false),
            b"'/tmp/a b' '/tmp/c'\\''d'".to_vec()
        );
        assert!(injection_paths_bytes(ShellFamily::Posix, &[], false).is_empty());
    }

    #[test]
    fn upload_quoting_and_bracketed_paste_for_every_shell_family() {
        let posix_path = Path::new("/tmp/remote dir/it's.txt");
        assert_eq!(
            quote_path(ShellFamily::Posix, posix_path),
            "'/tmp/remote dir/it'\\''s.txt'"
        );
        let fish_path = Path::new(r"/tmp/it's\here");
        assert_eq!(
            quote_path(ShellFamily::Fish, fish_path),
            r"'/tmp/it\'s\\here'"
        );
        let ps_path = Path::new(r"C:\Users\me\it's.txt");
        assert_eq!(
            quote_path(ShellFamily::PowerShell, ps_path),
            r"'C:\Users\me\it''s.txt'"
        );
        let cmd_path = Path::new(r"C:\Users\me\a b.txt");
        assert_eq!(
            quote_path(ShellFamily::Cmd, cmd_path),
            r#""C:\Users\me\a b.txt""#
        );

        let bare = injection_bytes(ShellFamily::Posix, posix_path, false);
        assert_eq!(bare, b"'/tmp/remote dir/it'\\''s.txt'".to_vec());
        assert!(!bare.ends_with(b" "));
        let bracketed = injection_bytes(ShellFamily::Posix, posix_path, true);
        let mut expected = Vec::new();
        expected.extend_from_slice(b"\x1b[200~");
        expected.extend_from_slice(&bare);
        expected.extend_from_slice(b"\x1b[201~");
        assert_eq!(bracketed, expected);

        assert_eq!(shell_family_for(Path::new("/bin/bash")), ShellFamily::Posix);
        assert_eq!(
            shell_family_for(Path::new("/usr/bin/fish")),
            ShellFamily::Fish
        );
        assert_eq!(
            shell_family_for(Path::new(r"C:\Program Files\PowerShell\7\pwsh.exe")),
            ShellFamily::PowerShell
        );
        assert_eq!(
            shell_family_for(Path::new(r"C:\Windows\System32\powershell.exe")),
            ShellFamily::PowerShell
        );
        assert_eq!(
            shell_family_for(Path::new(r"C:\Windows\System32\cmd.exe")),
            ShellFamily::Cmd
        );
        assert_eq!(
            shell_family_for(Path::new("/unknown/shell")),
            ShellFamily::Posix
        );
    }

    #[test]
    fn upload_enforces_declared_and_received_byte_limits() {
        let dir = TempDir::new("limits");
        let default_limit = 20 * BYTES_PER_MB;

        let mut sink = UploadSink::new(&config(&dir.path, 20));
        assert_eq!(sink.max_bytes(), default_limit);
        // Declared over the default 20 MiB cap is rejected before creating a temp file.
        let error = sink
            .start(1, "big.bin", [0u8; 32], default_limit + 1)
            .unwrap_err();
        assert_eq!(error, UploadError::TooLarge);
        assert_eq!(error.to_string(), "upload too large");
        assert!(!sink.is_active());
        assert!(dir_entries(&dir.path).is_empty());

        // Exactly at the cap is accepted; received bytes over the cap abort and clean up.
        sink.start(2, "ok.bin", digest(&[]), default_limit)
            .expect("declared at cap allowed");
        assert!(sink.is_active());
        assert!(sink.temp_path().is_some());
        let too_big = vec![0u8; (default_limit + 1) as usize];
        let error = sink.chunk(2, &too_big).unwrap_err();
        assert_eq!(error, UploadError::TooLarge);
        assert!(!sink.is_active());
        assert!(dir_entries(&dir.path).is_empty());

        // Configured lower limit (1 MiB) on declared and received bytes.
        let mut low = UploadSink::new(&config(&dir.path, 1));
        let error = low
            .start(3, "low.bin", [0u8; 32], BYTES_PER_MB + 1)
            .unwrap_err();
        assert_eq!(error, UploadError::TooLarge);
        low.start(4, "low.bin", [0u8; 32], BYTES_PER_MB)
            .expect("at lower cap");
        let error = low
            .chunk(4, &vec![1u8; (BYTES_PER_MB + 1) as usize])
            .unwrap_err();
        assert_eq!(error, UploadError::TooLarge);
        assert!(!low.is_active());
        assert!(dir_entries(&dir.path).is_empty());
        // Received bytes above the declared length (still under the byte cap) also fail.
        low.start(5, "short.bin", [0u8; 32], 4).expect("start");
        let error = low.chunk(5, &[1, 2, 3, 4, 5]).unwrap_err();
        assert!(matches!(error, UploadError::Failed(_)));
        assert!(!low.is_active());
        assert!(dir_entries(&dir.path).is_empty());

        // Configured higher limit (4096 MiB) allows a 21 MiB declaration.
        let mut high = UploadSink::new(&config(&dir.path, 4096));
        assert_eq!(high.max_bytes(), 4096 * BYTES_PER_MB);
        high.start(6, "twentyone.bin", [0u8; 32], 21 * BYTES_PER_MB)
            .expect("higher configured cap");
        high.abort();
        assert!(!high.is_active());
        assert!(dir_entries(&dir.path).is_empty());
    }

    #[test]
    fn upload_success_digest_mismatch_short_and_abort_cleanup() {
        let dir = TempDir::new("digest");
        let mut sink = UploadSink::new(&config(&dir.path, 20));
        let content = b"hello upload world";
        let finished = upload_bytes(&mut sink, 7, "note.txt", content).expect("upload");
        assert_eq!(finished.id, 7);
        assert_eq!(finished.len, content.len() as u64);
        assert_eq!(finished.remote_path, dir.path.join("note.txt"));
        assert_eq!(std::fs::read(&finished.remote_path).unwrap(), content);
        assert!(
            dir_entries(&dir.path)
                .iter()
                .all(|entry| entry == "note.txt")
        );

        // Digest mismatch fails, unlinks temp and writes no final file.
        sink.start(8, "bad.txt", [9u8; 32], content.len() as u64)
            .expect("start");
        sink.chunk(8, content).expect("chunk");
        let error = sink.finish(8).unwrap_err();
        assert!(error.to_string().contains("digest mismatch"));
        assert!(!sink.is_active());
        assert!(
            dir_entries(&dir.path)
                .iter()
                .all(|entry| entry != "bad.txt")
        );
        no_temp_files(&dir.path);

        // Short upload (received < declared) fails cleanly.
        sink.start(9, "short.txt", digest(b"abc"), 4)
            .expect("start");
        sink.chunk(9, b"abc").expect("chunk");
        let error = sink.finish(9).unwrap_err();
        assert!(error.to_string().contains("size mismatch"));
        assert!(!sink.is_active());
        assert!(
            dir_entries(&dir.path)
                .iter()
                .all(|entry| entry != "short.txt")
        );
        no_temp_files(&dir.path);

        // Abort midway removes the temp file and allows a fresh upload.
        sink.start(10, "aborted.txt", digest(b"data"), 4)
            .expect("start");
        sink.chunk(10, b"da").expect("chunk");
        let temp = sink.temp_path().expect("temp").to_path_buf();
        assert!(temp.exists());
        sink.abort();
        assert!(!temp.exists());
        assert!(!sink.is_active());
        assert!(upload_bytes(&mut sink, 11, "again.txt", b"data").is_ok());
        no_temp_files(&dir.path);
    }

    #[test]
    fn upload_collisions_chain_without_overwriting_existing() {
        let dir = TempDir::new("collision");
        std::fs::write(dir.path.join("report.txt"), b"original").expect("seed");
        std::fs::write(dir.path.join("archive.tar.gz"), b"old-archive").expect("seed");
        std::fs::write(dir.path.join("notes"), b"old-notes").expect("seed");
        let mut sink = UploadSink::new(&config(&dir.path, 20));

        let first = upload_bytes(&mut sink, 1, "report.txt", b"one").expect("upload one");
        assert_eq!(first.remote_path, dir.path.join("report-1.txt"));
        assert_eq!(
            std::fs::read(dir.path.join("report.txt")).unwrap(),
            b"original"
        );
        assert_eq!(std::fs::read(&first.remote_path).unwrap(), b"one");

        let second = upload_bytes(&mut sink, 2, "report.txt", b"two").expect("upload two");
        assert_eq!(second.remote_path, dir.path.join("report-2.txt"));
        assert_eq!(std::fs::read(&second.remote_path).unwrap(), b"two");
        assert_eq!(
            std::fs::read(dir.path.join("report-1.txt")).unwrap(),
            b"one"
        );

        let archive = upload_bytes(&mut sink, 3, "archive.tar.gz", b"new").expect("upload archive");
        assert_eq!(archive.remote_path, dir.path.join("archive.tar-1.gz"));
        assert_eq!(
            std::fs::read(dir.path.join("archive.tar.gz")).unwrap(),
            b"old-archive"
        );

        let notes = upload_bytes(&mut sink, 4, "notes", b"new-notes").expect("upload notes");
        assert_eq!(notes.remote_path, dir.path.join("notes-1"));
        assert_eq!(std::fs::read(dir.path.join("notes")).unwrap(), b"old-notes");
        no_temp_files(&dir.path);
    }

    #[test]
    fn upload_traversal_and_long_unicode_names_stay_inside_directory() {
        let parent = TempDir::new("names-parent");
        let remote = parent.path.join("remote");
        let mut sink = UploadSink::new(&config(&remote, 20));

        let evil = upload_bytes(&mut sink, 1, "../../evil.sh", b"evil").expect("traversal");
        assert_eq!(evil.remote_path, remote.join("evil.sh"));
        assert!(!parent.path.join("evil.sh").exists());
        assert!(!parent.path.join("..").join("evil.sh").exists());

        let win = upload_bytes(&mut sink, 2, "..\\..\\windows.txt", b"w").expect("backslash");
        assert_eq!(win.remote_path, remote.join("windows.txt"));

        let dots = upload_bytes(&mut sink, 3, "..", b"dotdot").expect("dotdot");
        assert_eq!(dots.remote_path, remote.join("upload"));
        let dot = upload_bytes(&mut sink, 4, ".", b"dot").expect("dot");
        assert_eq!(dot.remote_path, remote.join("upload-1"));

        let control = upload_bytes(&mut sink, 5, "bad\x00\n\rname.txt", b"c").expect("control");
        assert_eq!(control.remote_path, remote.join("badname.txt"));

        let long_stem = "\u{e9}".repeat(80);
        let long_ext = "\u{1f642}".repeat(20);
        let long_name = format!("{long_stem}.{long_ext}");
        let long = upload_bytes(&mut sink, 6, &long_name, b"long").expect("long unicode");
        assert_eq!(long.remote_path.parent(), Some(remote.as_path()));
        let file_name = long
            .remote_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let (stem, extension) = split_name(&file_name);
        assert!(stem.len() <= MAX_STEM_BYTES);
        assert!(extension.as_ref().unwrap().len() <= MAX_EXTENSION_BYTES);
        assert!(file_name.is_char_boundary(0));
        no_temp_files(&remote);
    }

    #[test]
    fn upload_temp_file_creation_is_exclusive_on_collision() {
        let dir = TempDir::new("temp-collision");
        let existing = dir.path.join(".sodium-upload-0");
        std::fs::write(&existing, b"existing").expect("seed temp name");
        let (mut file, path) = create_exclusive_temp(&dir.path, 0).expect("exclusive temp");
        assert_eq!(path, dir.path.join(".sodium-upload-1"));
        assert_eq!(std::fs::read(&existing).unwrap(), b"existing");
        file.write_all(b"new").expect("write new temp");
        drop(file);
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read(&existing).unwrap(), b"existing");
    }

    #[test]
    fn reconfigure_updates_remote_dir_and_size_cap() {
        let mut sink = UploadSink::new(&UploadConfig {
            remote_dir: "/a".to_string(),
            max_mb: 20,
        });
        sink.reconfigure(&UploadConfig {
            remote_dir: "/b".to_string(),
            max_mb: 2,
        });
        assert_eq!(sink.remote_dir(), Path::new("/b"));
        assert_eq!(sink.max_bytes(), 2 * BYTES_PER_MB);
    }

    #[tokio::test]
    async fn upload_injects_into_active_pane_and_missing_pane_fails() {
        use crate::session::SessionManager;

        let dir = TempDir::new("inject");
        let mut manager = SessionManager::new(None);
        manager.attach("work", 40, 8).expect("attach");
        let first_pane = manager.session("work").unwrap().active_pane_id();
        manager.new_pane("work").expect("second pane");

        let mut sink = UploadSink::new(&config(&dir.path, 1));
        let finished = upload_bytes(&mut sink, 1, "drop me.txt", b"payload").expect("upload");
        assert_eq!(finished.remote_path, dir.path.join("drop me.txt"));

        {
            let session = manager.session_mut("work").unwrap();
            session
                .inject_upload(&finished)
                .await
                .expect("inject into focused pane");
        }
        manager
            .close_pane("work", first_pane)
            .expect("close first pane");
        {
            let session = manager.session_mut("work").unwrap();
            let error = session
                .inject_upload_to(first_pane, &finished)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("not found"));
        }
        manager.close_session("work").expect("close");
    }
}

//! Local daemon transports: Unix socket, Windows named pipe and the stdio bridge (R62, R75–R77).

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// Default local endpoint: Unix socket path or Windows named pipe path.
pub fn default_endpoint() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("sodium").join("daemon.sock");
        }
        PathBuf::from(format!("/tmp/sodium-{}", current_uid())).join("daemon.sock")
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
        PathBuf::from(format!(r"\\.\pipe\sodium-{user}"))
    }
    #[cfg(not(any(unix, windows)))]
    {
        PathBuf::from("sodium.sock")
    }
}

/// Default local endpoint for the session-owning host process.
pub fn default_host_endpoint() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("sodium").join("daemon-host.sock");
        }
        PathBuf::from(format!("/tmp/sodium-{}", current_uid())).join("daemon-host.sock")
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
        PathBuf::from(format!(r"\\.\pipe\sodium-{user}-host"))
    }
    #[cfg(not(any(unix, windows)))]
    {
        PathBuf::from("sodium-host.sock")
    }
}

#[cfg(unix)]
fn current_uid() -> u32 {
    nix::unistd::geteuid().as_raw()
}

/// Arguments passed to `ssh` for both remote attach and remote control.
pub fn ssh_argv(target: &str) -> Vec<String> {
    vec![
        "-T".to_string(),
        target.to_string(),
        "sodium".to_string(),
        "bridge".to_string(),
    ]
}

/// Program and arguments used for an SSH bridge child.
pub fn ssh_command(target: &str) -> (String, Vec<String>) {
    ("ssh".to_string(), ssh_argv(target))
}

/// A client byte stream: local socket/named pipe or an SSH stdio bridge child.
pub enum ClientStream {
    Local(Stream),
    Ssh(Box<SshStream>),
}

/// Duplex stream over an `ssh -T <target> sodium bridge` child process.
pub struct SshStream {
    stdin: ChildStdin,
    stdout: ChildStdout,
    child: Child,
}

impl Drop for SshStream {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl AsyncRead for ClientStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ClientStream::Local(stream) => Pin::new(stream).poll_read(cx, buf),
            ClientStream::Ssh(stream) => Pin::new(&mut stream.stdout).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ClientStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            ClientStream::Local(stream) => Pin::new(stream).poll_write(cx, buf),
            ClientStream::Ssh(stream) => Pin::new(&mut stream.stdin).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ClientStream::Local(stream) => Pin::new(stream).poll_flush(cx),
            ClientStream::Ssh(stream) => Pin::new(&mut stream.stdin).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ClientStream::Local(stream) => Pin::new(stream).poll_shutdown(cx),
            ClientStream::Ssh(stream) => Pin::new(&mut stream.stdin).poll_shutdown(cx),
        }
    }
}

/// Spawn the SSH bridge child for `target`.
pub fn spawn_ssh(target: &str) -> io::Result<SshStream> {
    let (program, args) = ssh_command(target);
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("ssh connection failed: missing stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("ssh connection failed: missing stdout"))?;
    Ok(SshStream {
        stdin,
        stdout,
        child,
    })
}

/// One accepted or connecting client byte stream.
pub enum Stream {
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    #[cfg(windows)]
    Pipe(tokio::net::windows::named_pipe::NamedPipeServer),
    #[cfg(windows)]
    PipeClient(tokio::net::windows::named_pipe::NamedPipeClient),
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Stream::Unix(stream) => Pin::new(stream).poll_read(cx, buf),
            #[cfg(windows)]
            Stream::Pipe(stream) => Pin::new(stream).poll_read(cx, buf),
            #[cfg(windows)]
            Stream::PipeClient(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            #[cfg(unix)]
            Stream::Unix(stream) => Pin::new(stream).poll_write(cx, buf),
            #[cfg(windows)]
            Stream::Pipe(stream) => Pin::new(stream).poll_write(cx, buf),
            #[cfg(windows)]
            Stream::PipeClient(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Stream::Unix(stream) => Pin::new(stream).poll_flush(cx),
            #[cfg(windows)]
            Stream::Pipe(stream) => Pin::new(stream).poll_flush(cx),
            #[cfg(windows)]
            Stream::PipeClient(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Stream::Unix(stream) => Pin::new(stream).poll_shutdown(cx),
            #[cfg(windows)]
            Stream::Pipe(stream) => Pin::new(stream).poll_shutdown(cx),
            #[cfg(windows)]
            Stream::PipeClient(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

/// A bound local listener. Dropping it removes the Unix socket path.
pub struct Listener {
    endpoint: PathBuf,
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(windows)]
    pending: tokio::sync::Mutex<Option<tokio::net::windows::named_pipe::NamedPipeServer>>,
}

impl Listener {
    /// Bind the endpoint as the singleton daemon owner (R75, R76).
    pub fn bind(endpoint: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            prepare_unix_endpoint(endpoint)?;
            let inner = tokio::net::UnixListener::bind(endpoint).map_err(|error| {
                if error.kind() == io::ErrorKind::AddrInUse {
                    io::Error::new(io::ErrorKind::AddrInUse, "daemon already running")
                } else {
                    error
                }
            })?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self {
                endpoint: endpoint.to_path_buf(),
                inner,
            })
        }
        #[cfg(windows)]
        {
            let server = create_pipe(endpoint, true)?;
            Ok(Self {
                endpoint: endpoint.to_path_buf(),
                pending: tokio::sync::Mutex::new(Some(server)),
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = endpoint;
            Err(io::Error::other("unsupported platform transport"))
        }
    }

    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    /// Accept the next client connection.
    pub async fn accept(&self) -> io::Result<Stream> {
        #[cfg(unix)]
        {
            let (stream, _) = self.inner.accept().await?;
            Ok(Stream::Unix(stream))
        }
        #[cfg(windows)]
        {
            let mut guard = self.pending.lock().await;
            let server = guard
                .as_ref()
                .ok_or_else(|| io::Error::other("pipe listener has no pending instance"))?;
            server.connect().await?;
            let connected = guard
                .take()
                .ok_or_else(|| io::Error::other("pipe listener lost its instance"))?;
            let next = create_pipe(&self.endpoint, false)?;
            *guard = Some(next);
            Ok(Stream::Pipe(connected))
        }
        #[cfg(not(any(unix, windows)))]
        {
            Err(io::Error::other("unsupported platform transport"))
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.endpoint);
        }
    }
}

/// Connect once to the local endpoint.
pub async fn connect(endpoint: &Path) -> io::Result<Stream> {
    #[cfg(unix)]
    {
        let stream = tokio::net::UnixStream::connect(endpoint).await?;
        Ok(Stream::Unix(stream))
    }
    #[cfg(windows)]
    {
        // The daemon keeps a single listening pipe instance and creates the next one only after
        // accepting a client. Consecutive connects (`sodium bridge` probes then connects, or
        // several clients starting together) can see ERROR_PIPE_BUSY for that brief window.
        const ERROR_PIPE_BUSY: i32 = 231;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
                Ok(client) => return Ok(Stream::PipeClient(client)),
                Err(error)
                    if error.raw_os_error() == Some(ERROR_PIPE_BUSY)
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = endpoint;
        Err(io::Error::other("unsupported platform transport"))
    }
}

/// Retry connecting to a starting daemon until `timeout` elapses (R75).
pub async fn connect_wait(endpoint: &Path, timeout: Duration) -> io::Result<Stream> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match connect(endpoint).await {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(error);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
}

/// Copy bytes bidirectionally between an arbitrary duplex stream and the daemon endpoint.
///
/// This is the bridge used over SSH stdio; tests drive it over an in-memory duplex pair (R62).
pub async fn bridge_stream<S>(mut stream: S, endpoint: &Path) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut daemon = connect(endpoint).await?;
    tokio::io::copy_bidirectional(&mut stream, &mut daemon).await?;
    Ok(())
}

/// The real `sodium bridge` data path: stdin/stdout copied byte-for-byte to the local socket.
pub async fn bridge_stdio(endpoint: &Path) -> io::Result<()> {
    struct Stdio {
        stdin: tokio::io::Stdin,
        stdout: tokio::io::Stdout,
    }
    impl AsyncRead for Stdio {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.get_mut().stdin).poll_read(cx, buf)
        }
    }
    impl AsyncWrite for Stdio {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.get_mut().stdout).poll_write(cx, buf)
        }
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.get_mut().stdout).poll_flush(cx)
        }
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.get_mut().stdout).poll_shutdown(cx)
        }
    }
    let mut daemon = connect(endpoint).await?;
    let mut stdio = Stdio {
        stdin: tokio::io::stdin(),
        stdout: tokio::io::stdout(),
    };
    tokio::io::copy_bidirectional(&mut stdio, &mut daemon).await?;
    Ok(())
}

#[cfg(unix)]
fn prepare_unix_endpoint(endpoint: &Path) -> io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};

    if let Some(parent) = endpoint.parent()
        && !parent.as_os_str().is_empty()
    {
        if !parent.exists() {
            std::fs::create_dir_all(parent)?;
        }
        let shared_temp = parent == std::env::temp_dir() || parent == Path::new("/");
        if !shared_temp {
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    match std::fs::symlink_metadata(endpoint) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(metadata) => {
            if std::os::unix::net::UnixStream::connect(endpoint).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "daemon already running",
                ));
            }
            let owned_socket = metadata.file_type().is_socket()
                && metadata.uid() == nix::unistd::geteuid().as_raw();
            if !owned_socket {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "socket path '{}' exists and is not a socket owned by the current user",
                        endpoint.display()
                    ),
                ));
            }
            std::fs::remove_file(endpoint)?;
            Ok(())
        }
    }
}

#[cfg(windows)]
fn create_pipe(
    endpoint: &Path,
    first_instance: bool,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let mut security = UserOnlySecurity::new()?;
    let mut options = ServerOptions::new();
    options.first_pipe_instance(first_instance);
    options.reject_remote_clients(true);
    // SAFETY: `security` owns a valid SECURITY_ATTRIBUTES whose security descriptor is alive
    // for the duration of the CreateNamedPipe call; tokio copies the descriptor into the pipe.
    unsafe {
        options
            .create_with_security_attributes_raw(endpoint.as_os_str(), security.as_mut_ptr().cast())
    }
}

// Raw Win32 FFI keeps the security descriptor DACL restricted to the current user without
// pulling in the full windows crate surface for one call (R: named pipe DACL).
#[cfg(windows)]
mod win_ffi {
    use std::ffi::c_void;

    pub type Handle = *mut c_void;
    pub type Bool = i32;
    pub type Dword = u32;

    #[repr(C)]
    pub struct SecurityAttributes {
        pub n_length: Dword,
        pub lp_security_descriptor: *mut c_void,
        pub b_inherit_handle: Bool,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        pub fn OpenProcessToken(process: Handle, desired_access: Dword, token: *mut Handle)
        -> Bool;
        pub fn GetTokenInformation(
            token: Handle,
            class: i32,
            info: *mut c_void,
            len: Dword,
            ret_len: *mut Dword,
        ) -> Bool;
        pub fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> Bool;
        pub fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_sd: *const u16,
            revision: Dword,
            sd: *mut *mut c_void,
            sd_size: *mut Dword,
        ) -> Bool;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetCurrentProcess() -> Handle;
        pub fn CloseHandle(handle: Handle) -> Bool;
        pub fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }
}

#[cfg(windows)]
struct UserOnlySecurity {
    attrs: win_ffi::SecurityAttributes,
    descriptor: *mut std::ffi::c_void,
}

#[cfg(windows)]
impl UserOnlySecurity {
    fn new() -> io::Result<Self> {
        use std::ffi::c_void;
        use std::ptr;

        unsafe {
            let mut token: win_ffi::Handle = ptr::null_mut();
            if win_ffi::OpenProcessToken(win_ffi::GetCurrentProcess(), 0x0008, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let sid_string = match current_user_sid(token) {
                Ok(value) => value,
                Err(error) => {
                    win_ffi::CloseHandle(token);
                    return Err(error);
                }
            };
            win_ffi::CloseHandle(token);
            let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid_string})")
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut descriptor: *mut c_void = ptr::null_mut();
            if win_ffi::ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                ptr::null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let attrs = win_ffi::SecurityAttributes {
                n_length: std::mem::size_of::<win_ffi::SecurityAttributes>() as u32,
                lp_security_descriptor: descriptor,
                b_inherit_handle: 0,
            };
            Ok(Self { attrs, descriptor })
        }
    }

    fn as_mut_ptr(&mut self) -> *mut win_ffi::SecurityAttributes {
        &mut self.attrs
    }
}

#[cfg(windows)]
impl Drop for UserOnlySecurity {
    fn drop(&mut self) {
        unsafe {
            win_ffi::LocalFree(self.descriptor);
        }
    }
}

#[cfg(windows)]
fn current_user_sid(token: win_ffi::Handle) -> io::Result<String> {
    use std::ffi::c_void;
    use std::ptr;

    unsafe {
        let mut needed: u32 = 0;
        win_ffi::GetTokenInformation(token, 1, ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut words = vec![0u64; needed.div_ceil(8) as usize];
        let buffer = words.as_mut_ptr().cast::<c_void>();
        if win_ffi::GetTokenInformation(token, 1, buffer, needed, &mut needed) == 0 {
            return Err(io::Error::last_os_error());
        }
        let sid = *(buffer as *const *mut c_void);
        let mut sid_ptr: *mut u16 = ptr::null_mut();
        if win_ffi::ConvertSidToStringSidW(sid, &mut sid_ptr) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0usize;
        while *sid_ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(sid_ptr, len);
        let text = String::from_utf16_lossy(slice);
        win_ffi::LocalFree(sid_ptr.cast::<c_void>());
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_endpoint(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        #[cfg(unix)]
        {
            let dir =
                std::env::temp_dir().join(format!("sodium-{tag}-{}-{seq}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            dir.join("daemon.sock")
        }
        #[cfg(windows)]
        {
            PathBuf::from(format!(
                r"\\.\pipe\sodium-test-{tag}-{}-{seq}",
                std::process::id()
            ))
        }
    }

    #[tokio::test]
    async fn server_transport_singleton_bind_and_roundtrip() {
        let endpoint = unique_endpoint("singleton");
        let listener = Listener::bind(&endpoint).expect("bind");
        assert!(Listener::bind(&endpoint).is_err(), "second bind must fail");
        let client_task = tokio::spawn({
            let endpoint = endpoint.clone();
            async move {
                let mut stream = connect(&endpoint).await.expect("connect");
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                stream.write_all(b"ping").await.expect("write");
                let mut buf = [0u8; 4];
                stream.read_exact(&mut buf).await.expect("read");
                assert_eq!(&buf, b"ping");
            }
        });
        let mut server = listener.accept().await.expect("accept");
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = [0u8; 4];
        server.read_exact(&mut buf).await.expect("server read");
        assert_eq!(&buf, b"ping");
        server.write_all(&buf).await.expect("server write");
        client_task.await.expect("client");
        drop(server);
        drop(listener);
        #[cfg(unix)]
        assert!(!endpoint.exists(), "dropping listener removes socket");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn server_transport_stale_socket_recovery_and_unowned_path() {
        use std::os::unix::net::UnixListener as StdListener;
        let endpoint = unique_endpoint("stale");
        {
            let _stale = StdListener::bind(&endpoint).expect("stale bind");
            // Dropping std listener leaves the socket file behind.
        }
        assert!(endpoint.exists());
        let listener = Listener::bind(&endpoint).expect("recover stale socket");
        drop(listener);
        assert!(!endpoint.exists());

        let endpoint = unique_endpoint("unowned");
        std::fs::write(&endpoint, b"keep").expect("write regular file");
        let error = match Listener::bind(&endpoint) {
            Ok(_) => panic!("regular file must not be replaced"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("not a socket owned by the current user"),
            "{error}"
        );
        assert_eq!(std::fs::read(&endpoint).expect("unchanged"), b"keep");
        let _ = std::fs::remove_file(&endpoint);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn named_pipe_connect_retries_while_listener_creates_next_instance() {
        let endpoint = unique_endpoint("burst");
        let listener = Listener::bind(&endpoint).expect("bind");
        let accept_task = tokio::spawn(async move {
            for _ in 0..3 {
                let _stream = listener.accept().await.expect("accept");
            }
        });
        // Back-to-back connects hit the window where the listener has accepted the previous
        // client but has not yet created its replacement pipe instance.
        let first = connect(&endpoint).await.expect("first connect");
        let second = connect(&endpoint).await.expect("second connect");
        let third = connect(&endpoint).await.expect("third connect");
        drop((first, second, third));
        accept_task.await.expect("accept task");
    }

    #[tokio::test]
    async fn server_transport_bridge_stream_copies_bytes_to_endpoint() {
        let endpoint = unique_endpoint("bridge");
        let listener = Listener::bind(&endpoint).expect("bind");
        let client_task = tokio::spawn({
            let endpoint = endpoint.clone();
            async move {
                let (client_side, bridge_side) = tokio::io::duplex(4096);
                tokio::spawn(async move {
                    let _ = bridge_stream(bridge_side, &endpoint).await;
                });
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut stream = client_side;
                stream.write_all(b"bridge-bytes").await.expect("write");
                let mut buf = [0u8; 12];
                stream.read_exact(&mut buf).await.expect("read");
                buf
            }
        });
        let mut server = listener.accept().await.expect("accept");
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = [0u8; 12];
        server.read_exact(&mut buf).await.expect("server read");
        assert_eq!(&buf, b"bridge-bytes");
        server.write_all(&buf).await.expect("server write");
        let echoed = client_task.await.expect("client");
        assert_eq!(&echoed, b"bridge-bytes");
        drop(server);
        drop(listener);
    }
}

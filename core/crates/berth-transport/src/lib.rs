//! Local IPC transport shared by every Berth client and shell.
//!
//! One API hides the platform split: Unix domain sockets on Unix, named pipes
//! on Windows. The wire format is unchanged NDJSON (docs/03-protocol.md), so a
//! Linux shell, a Windows shell and the macOS app all speak the same protocol.
//!
//! Key exports: [`connect`], [`bind`], [`LocalStream`], [`Framer`].

use std::io;
use std::path::{Path, PathBuf};

use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::traits::{Listener as _, ListenerExt, Stream as _};
#[cfg(unix)]
use interprocess::local_socket::{GenericFilePath, ToFsName};
#[cfg(windows)]
use interprocess::local_socket::{GenericNamespaced, ToNsName};

pub use interprocess::local_socket::{Listener, Name, Stream as LocalStream};

/// Default cap for one NDJSON request line. Matches the Swift server and
/// `docs/03-protocol.md` (8 MiB).
pub const MAX_LINE_BYTES: usize = 8 << 20;

/// Convert a path (or, on Windows, a pipe name like `\\.\pipe\berth`) into a
/// transport name.
pub fn name_for(path: &Path) -> io::Result<Name<'static>> {
    #[cfg(unix)]
    {
        path.to_path_buf().to_fs_name::<GenericFilePath>()
    }
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        let bare = raw
            .strip_prefix(r"\\.\pipe\")
            .or_else(|| raw.strip_prefix(r"\\.\PIPE\"))
            .unwrap_or(&raw);
        bare.to_string().to_ns_name::<GenericNamespaced>()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Berth transport is not implemented on this platform",
        ))
    }
}

/// Connect as a client.
pub fn connect(path: &Path) -> io::Result<LocalStream> {
    LocalStream::connect(name_for(path)?)
}

/// Path of the lock file that serializes ownership of a local endpoint.
///
/// Unix keeps it beside the socket. Windows derives it from the pipe name
/// under the per-user temp directory, because a pipe name is not a file.
pub fn lock_path(endpoint: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        let mut name = endpoint.as_os_str().to_os_string();
        name.push(".lock");
        PathBuf::from(name)
    }
    #[cfg(windows)]
    {
        let raw = endpoint.to_string_lossy();
        let bare = raw
            .strip_prefix(r"\\.\pipe\")
            .or_else(|| raw.strip_prefix(r"\\.\PIPE\"))
            .unwrap_or(&raw);
        let safe: String = bare
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        std::env::temp_dir()
            .join("berth")
            .join(format!("{safe}.lock"))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = endpoint;
        PathBuf::new()
    }
}

/// Exclusive ownership guard for a local endpoint.
///
/// The OS releases the lock when the guard is dropped or the process dies.
/// The lock file is left in place so concurrent starters always open the same
/// inode.
pub struct EndpointLock {
    file: std::fs::File,
    path: PathBuf,
}

impl EndpointLock {
    /// The lock file held by this guard.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl std::fmt::Debug for EndpointLock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EndpointLock")
            .field("path", &self.path)
            .finish()
    }
}

impl Drop for EndpointLock {
    #[cfg(unix)]
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        // SAFETY: the descriptor is valid while `self.file` is alive.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }

    #[cfg(windows)]
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
        use windows_sys::Win32::System::IO::OVERLAPPED;
        let handle = self.file.as_raw_handle();
        let mut overlapped = OVERLAPPED::default();
        // SAFETY: handle belongs to `self.file` and the range matches the lock.
        unsafe {
            UnlockFileEx(handle, 0, u32::MAX, u32::MAX, &mut overlapped);
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn drop(&mut self) {}
}

/// Take exclusive ownership of an endpoint before binding it.
///
/// Returns `AddrInUse` when another live instance already owns the endpoint.
/// A stale socket or lock file left by a crashed process is reclaimed.
pub fn lock_endpoint(endpoint: &Path) -> io::Result<EndpointLock> {
    #[cfg(not(any(unix, windows)))]
    {
        let _ = endpoint;
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Berth transport is not implemented on this platform",
        ));
    }

    let path = lock_path(endpoint);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::io::AsRawFd;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        // SAFETY: the descriptor is valid for the call.
        let held = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if held != 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::WouldBlock {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("another Berth already owns {}", endpoint.display()),
                ));
            }
            return Err(error);
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
        };
        use windows_sys::Win32::System::IO::OVERLAPPED;
        let handle = file.as_raw_handle();
        let mut overlapped = OVERLAPPED::default();
        let held = unsafe {
            LockFileEx(
                handle,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            )
        };
        if held == 0 {
            let error = io::Error::last_os_error();
            // ERROR_LOCK_VIOLATION (33) means another instance holds the lock.
            if error.raw_os_error() == Some(33) {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("another Berth already owns {}", endpoint.display()),
                ));
            }
            return Err(error);
        }
    }

    Ok(EndpointLock { file, path })
}

/// The uid of the process on the other end of a local connection, when the
/// platform exposes it. Windows named pipes have no uid; [`peer_is_same_user`]
/// compares the named-pipe client's process-token SID instead.
#[cfg(unix)]
pub fn peer_uid(stream: &LocalStream) -> io::Result<Option<u32>> {
    use interprocess::local_socket::traits::StreamCommon as _;
    let creds = stream.peer_creds()?;
    Ok(creds.euid())
}

#[cfg(not(unix))]
pub fn peer_uid(_stream: &LocalStream) -> io::Result<Option<u32>> {
    Ok(None)
}

/// The effective uid of this process, used to compare with [`peer_uid`].
pub fn current_uid() -> u32 {
    #[cfg(unix)]
    unsafe {
        libc::geteuid()
    }
    #[cfg(not(unix))]
    0
}

/// Whether the process on the other end of `stream` belongs to the same user
/// as this process. Unix compares effective uids; Windows resolves the
/// named-pipe client's process-token SID and compares it with this process's
/// user SID. An endpoint that cannot report the peer's identity is refused.
#[cfg(unix)]
pub fn peer_is_same_user(stream: &LocalStream) -> io::Result<bool> {
    Ok(peer_uid(stream)? == Some(current_uid()))
}

#[cfg(windows)]
pub fn peer_is_same_user(stream: &LocalStream) -> io::Result<bool> {
    use interprocess::local_socket::traits::StreamCommon as _;
    let creds = stream.peer_creds()?;
    let Some(pid) = creds.pid() else {
        return Ok(false);
    };
    Ok(process_token_user(pid)? == current_process_token_user()?)
}

#[cfg(not(any(unix, windows)))]
pub fn peer_is_same_user(_stream: &LocalStream) -> io::Result<bool> {
    Ok(false)
}

#[cfg(windows)]
fn current_process_token_user() -> io::Result<Vec<u8>> {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: the pseudo-handle needs no cleanup and is valid for token queries.
    let process = unsafe { GetCurrentProcess() };
    process_token_user_handle(process)
}

#[cfg(windows)]
fn process_token_user(pid: u32) -> io::Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: OpenProcess returns a null handle on failure; the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        let error = io::Error::last_os_error();
        return Err(io::Error::new(
            error.kind(),
            format!("open peer process {pid}: {error}"),
        ));
    }
    let user = process_token_user_handle(process);
    // SAFETY: the handle was opened above and is not used afterwards.
    unsafe {
        CloseHandle(process);
    }
    user
}

#[cfg(windows)]
fn process_token_user_handle(
    process: windows_sys::Win32::Foundation::HANDLE,
) -> io::Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        CopySid, GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::OpenProcessToken;

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `process` is a valid process handle; `token` is filled on success.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let mut needed: u32 = 0;
        // SAFETY: the first query with a null buffer reports the required size.
        unsafe {
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0u8; needed as usize];
        // SAFETY: `buffer` is `needed` bytes, the size the first call asked for.
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: GetTokenInformation filled a TOKEN_USER at the buffer start.
        let sid = unsafe { (*(buffer.as_ptr() as *const TOKEN_USER)).User.Sid };
        // SAFETY: `sid` points into the live token buffer.
        let length = unsafe { GetLengthSid(sid) };
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut bytes = vec![0u8; length as usize];
        // SAFETY: `bytes` has room for the SID and `sid` is valid.
        if unsafe { CopySid(length, bytes.as_mut_ptr().cast(), sid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(bytes)
    })();
    // SAFETY: the token was opened above and is not used afterwards.
    unsafe {
        CloseHandle(token);
    }
    result
}

/// Bound blocking reads and writes on a stream. Used by clients that speak a
/// request/response protocol without a separate reader thread. Named pipes on
/// Windows reject I/O timeouts, so that platform leaves them blocking.
pub fn set_timeouts(stream: &LocalStream, timeout: Option<std::time::Duration>) -> io::Result<()> {
    #[cfg(unix)]
    {
        stream.set_recv_timeout(timeout)?;
        stream.set_send_timeout(timeout)
    }
    #[cfg(not(unix))]
    {
        let _ = (stream, timeout);
        Ok(())
    }
}

/// Clone a stream so one task can read while another writes.
pub fn try_clone(stream: &LocalStream) -> io::Result<LocalStream> {
    use interprocess::TryClone as _;
    stream.try_clone()
}

/// Bind a server endpoint. On Unix the parent directory is created, a stale
/// socket file is removed, and the socket is `0600`.
pub fn bind(path: &Path) -> io::Result<Listener> {
    #[cfg(unix)]
    {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        // A previous crash can leave the socket file behind; it is ours
        // because the name comes from the per-user data directory.
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }

    let options = ListenerOptions::new().name(name_for(path)?);
    let listener = options.create_sync()?;
    #[cfg(unix)]
    {
        // `.mode()` is not supported on macOS (it returns Unsupported), so the
        // socket is hardened right after bind, as the Swift server does.
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(listener)
}

/// Wait for one connection (blocking).
pub fn accept(listener: &Listener) -> io::Result<LocalStream> {
    listener.accept()
}

/// Iterator over incoming connections; see [`ListenerExt`].
pub fn incoming(listener: &Listener) -> impl Iterator<Item = io::Result<LocalStream>> + '_ {
    listener.incoming()
}

/// Result of feeding bytes to a [`Framer`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Framed {
    /// Complete lines, with the trailing `\n` stripped.
    pub lines: Vec<String>,
    /// A line exceeded [`MAX_LINE_BYTES`]; the connection is desynchronised
    /// and the server must answer `payload_too_large` and close.
    pub oversized: bool,
}

/// Incremental NDJSON framing.
#[derive(Debug)]
pub struct Framer {
    buffer: Vec<u8>,
    max_line_bytes: usize,
    discarding_oversized: bool,
}

impl Default for Framer {
    fn default() -> Self {
        Self::new(MAX_LINE_BYTES)
    }
}

impl Framer {
    pub fn new(max_line_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max_line_bytes: max_line_bytes.max(1),
            discarding_oversized: false,
        }
    }

    /// Append bytes and return every complete line. Empty lines are ignored.
    pub fn append(&mut self, bytes: &[u8]) -> Framed {
        let mut out = Framed::default();

        if self.discarding_oversized {
            match bytes.iter().position(|b| *b == b'\n') {
                Some(index) => {
                    self.discarding_oversized = false;
                    self.buffer.clear();
                    self.consume(&bytes[index + 1..], &mut out);
                }
                None => return out,
            }
        } else {
            self.consume(bytes, &mut out);
        }
        out
    }

    fn consume(&mut self, bytes: &[u8], out: &mut Framed) {
        self.buffer.extend_from_slice(bytes);
        while let Some(index) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=index).collect();
            let line = &line[..line.len() - 1];
            if line.len() > self.max_line_bytes {
                out.oversized = true;
            } else if !line.is_empty() {
                // JSON is UTF-8; lossy conversion keeps the server answering a
                // canonical bad_request instead of dropping the connection.
                out.lines.push(String::from_utf8_lossy(line).into_owned());
            }
        }
        if self.buffer.len() > self.max_line_bytes {
            self.buffer.clear();
            self.discarding_oversized = true;
            out.oversized = true;
        }
    }

    /// Bytes that do not yet form a line.
    pub fn pending(&self) -> &[u8] {
        &self.buffer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_partial_and_multiple_lines() {
        let mut f = Framer::default();
        assert_eq!(f.append(b"{\"a\":1}").lines, Vec::<String>::new());
        assert_eq!(
            f.append(b"\n{\"b\":2}\n\n").lines,
            vec!["{\"a\":1}", "{\"b\":2}"]
        );
        assert!(f.pending().is_empty());
    }

    #[test]
    fn oversized_line_is_reported_and_discarded() {
        let mut f = Framer::new(8);
        let framed = f.append(b"{\"much\":\"too long\"}\nnext\n");
        assert!(framed.oversized);
        // The overlong line is rejected but framing resumes on the same chunk,
        // so a following complete line is still delivered.
        assert_eq!(framed.lines, vec!["next"]);
        assert_eq!(f.append(b"ok\n").lines, vec!["ok"]);
    }

    #[test]
    fn an_incomplete_oversized_line_is_dropped_until_newline() {
        let mut f = Framer::new(8);
        assert!(f.append(b"123456789").oversized);
        assert!(f.append(b"still the same line").lines.is_empty());
        assert_eq!(f.append(b"\nfine\n").lines, vec!["fine"]);
    }

    #[test]
    fn non_utf8_becomes_lossy_not_a_panic() {
        let mut f = Framer::default();
        let framed = f.append(b"\xff\xfe\n");
        assert_eq!(framed.lines.len(), 1);
        assert!(!framed.oversized);
    }

    #[cfg(unix)]
    #[test]
    fn given_a_local_connection_then_the_peer_is_this_process() {
        let dir = std::env::temp_dir().join(format!(
            "berth-peer-{}-{}",
            std::process::id(),
            crate::MAX_LINE_BYTES
        ));
        let _ = std::fs::remove_file(&dir);
        let listener = bind(&dir).unwrap();
        let _client = connect(&dir).unwrap();
        let server = listener.accept().unwrap();
        assert_eq!(peer_uid(&server).unwrap(), Some(current_uid()));
        assert!(peer_is_same_user(&server).unwrap());
        let _ = std::fs::remove_file(&dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn endpoint_lock_is_exclusive_and_reusable() {
        let dir = std::env::temp_dir().join(format!("berth-lock-{}", std::process::id()));
        let endpoint = dir.join("berth.sock");
        let _ = std::fs::remove_dir_all(&dir);
        let first = lock_endpoint(&endpoint).expect("first lock");
        assert_eq!(first.path(), lock_path(&endpoint).as_path());
        let second = lock_endpoint(&endpoint).expect_err("second lock must fail");
        assert_eq!(second.kind(), std::io::ErrorKind::AddrInUse);
        drop(first);
        let third = lock_endpoint(&endpoint).expect("lock released when dropped");
        drop(third);
        // A leftover lock file from a crashed owner does not block a new one.
        std::fs::write(lock_path(&endpoint), b"stale").unwrap();
        let fourth = lock_endpoint(&endpoint).expect("stale lock file is reusable");
        drop(fourth);
        let _ = std::fs::remove_file(lock_path(&endpoint));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

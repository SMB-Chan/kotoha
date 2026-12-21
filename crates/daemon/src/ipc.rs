//! Cross-platform IPC transport for `linuxime-daemon` (zero external crate dependencies).
//!
//! - Unix: Unix domain socket (`UnixListener` / `UnixStream`).
//! - Windows: Multi-instance Named Pipe (`\\.\pipe\kotoha-ime`) with an AppContainer +
//!   Low-Integrity compatible Security Descriptor so UWP / WinUI 3 (Windows 11 Notepad),
//!   Chrome/Edge LPAC, normal desktop apps, and elevated apps can all communicate safely.

use std::path::PathBuf;

#[cfg(unix)]
mod imp {
    use std::fs;
    use std::io::{self, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};

    pub struct IpcListener {
        listener: UnixListener,
        path: PathBuf,
    }

    pub struct IpcStream(UnixStream);

    impl IpcListener {
        pub fn bind(endpoint: &str) -> io::Result<Self> {
            let path = PathBuf::from(endpoint);
            if path.exists() {
                let _ = fs::remove_file(&path);
            }
            let listener = UnixListener::bind(&path)?;
            let _ = listener.set_nonblocking(false);
            Ok(Self { listener, path })
        }

        pub fn accept(&self) -> io::Result<IpcStream> {
            let (stream, _) = self.listener.accept()?;
            Ok(IpcStream(stream))
        }

        pub fn cleanup(&self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    impl Read for IpcStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for IpcStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    pub fn wake_listener(endpoint: &str) {
        let _ = UnixStream::connect(Path::new(endpoint));
    }

    pub fn setup_process_job() {}
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::io::{self, Read, Write};
    use std::ptr;

    type Handle = *mut c_void;
    type Bool = i32;
    type Dword = u32;

    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;
    const PIPE_ACCESS_DUPLEX: Dword = 0x0000_0003;
    const PIPE_TYPE_BYTE: Dword = 0x0000_0000;
    const PIPE_READMODE_BYTE: Dword = 0x0000_0000;
    const PIPE_WAIT: Dword = 0x0000_0000;
    const PIPE_UNLIMITED_INSTANCES: Dword = 255;
    const ERROR_PIPE_CONNECTED: Dword = 535;
    const ERROR_BROKEN_PIPE: Dword = 109;
    const SDDL_REVISION_1: Dword = 1;
    const GENERIC_READ: Dword = 0x8000_0000;
    const GENERIC_WRITE: Dword = 0x4000_0000;
    const OPEN_EXISTING: Dword = 3;
    const JOB_OBJECT_EXTENDED_LIMIT_INFO_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: Dword = 0x0000_2000;

    /// Grants Owner, SYSTEM, and Administrators full access; grants Interactive Users,
    /// ALL APPLICATION PACKAGES (UWP / Win11 Notepad), and ALL RESTRICTED APPLICATION
    /// PACKAGES (LPAC / Edge / Chrome) read+write; sets Low Mandatory Label so sandboxed
    /// processes are never blocked by Windows Mandatory Integrity Control (NO_WRITE_UP).
    const PIPE_SDDL: &str = "D:(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)(A;;GRGW;;;AC)(A;;GRGW;;;S-1-15-2-2)S:(ML;;NW;;;LW)";

    #[repr(C)]
    struct SecurityAttributes {
        n_length: Dword,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: Bool,
    }

    #[repr(C)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: Dword,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: Dword,
        affinity: usize,
        priority_class: Dword,
        scheduling_class: Dword,
    }

    #[repr(C)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: Dword,
            dw_pipe_mode: Dword,
            n_max_instances: Dword,
            n_out_buffer_size: Dword,
            n_in_buffer_size: Dword,
            n_default_time_out: Dword,
            lp_security_attributes: *mut SecurityAttributes,
        ) -> Handle;
        fn ConnectNamedPipe(h_named_pipe: Handle, lp_overlapped: *mut c_void) -> Bool;
        fn DisconnectNamedPipe(h_named_pipe: Handle) -> Bool;
        fn FlushFileBuffers(h_file: Handle) -> Bool;
        fn ReadFile(
            h_file: Handle,
            lp_buffer: *mut c_void,
            n_number_of_bytes_to_read: Dword,
            lp_number_of_bytes_read: *mut Dword,
            lp_overlapped: *mut c_void,
        ) -> Bool;
        fn WriteFile(
            h_file: Handle,
            lp_buffer: *const c_void,
            n_number_of_bytes_to_write: Dword,
            lp_number_of_bytes_written: *mut Dword,
            lp_overlapped: *mut c_void,
        ) -> Bool;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: Dword,
            dw_share_mode: Dword,
            lp_security_attributes: *mut SecurityAttributes,
            dw_creation_disposition: Dword,
            dw_flags_and_attributes: Dword,
            h_template_file: Handle,
        ) -> Handle;
        fn CloseHandle(h_object: Handle) -> Bool;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
        fn GetLastError() -> Dword;
        fn CreateJobObjectW(
            lp_job_attributes: *mut SecurityAttributes,
            lp_name: *const u16,
        ) -> Handle;
        fn SetInformationJobObject(
            h_job: Handle,
            job_object_information_class: u32,
            lp_job_object_information: *const c_void,
            cb_job_object_information_length: Dword,
        ) -> Bool;
        fn AssignProcessToJobObject(h_job: Handle, h_process: Handle) -> Bool;
        fn GetCurrentProcess() -> Handle;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: Dword,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut Dword,
        ) -> Bool;
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn normalize_pipe_name(endpoint: &str) -> String {
        if endpoint.starts_with(r"\\.\pipe\") || endpoint.starts_with(r"\\?\pipe\") {
            endpoint.to_string()
        } else {
            let trimmed = endpoint.trim_start_matches(['\\', '/']);
            format!(r"\\.\pipe\{trimmed}")
        }
    }

    struct OwnedSecurityDescriptor(*mut c_void);

    impl OwnedSecurityDescriptor {
        fn from_sddl(sddl: &str) -> io::Result<Self> {
            let wide = to_wide_nul(sddl);
            let mut sd: *mut c_void = ptr::null_mut();
            // SAFETY: FFI call initializes `sd` allocated via LocalAlloc on success.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            };
            if ok == 0 || sd.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(sd))
        }
    }

    impl Drop for OwnedSecurityDescriptor {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    fn create_pipe_instance(pipe_wide: &[u16], sd: &OwnedSecurityDescriptor) -> io::Result<Handle> {
        let mut sa = SecurityAttributes {
            n_length: std::mem::size_of::<SecurityAttributes>() as Dword,
            lp_security_descriptor: sd.0,
            b_inherit_handle: 0,
        };
        // SAFETY: `pipe_wide` is NUL-terminated and `sa` points to a valid security descriptor.
        let h = unsafe {
            CreateNamedPipeW(
                pipe_wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                65_536,
                65_536,
                5_000,
                &mut sa,
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(h)
    }

    pub struct IpcListener {
        pipe_wide: Vec<u16>,
        sd: OwnedSecurityDescriptor,
        next_handle: std::sync::Mutex<Option<Handle>>,
    }

    // SAFETY: `Handle` and security descriptor pointer are owned exclusively by `IpcListener`.
    unsafe impl Send for IpcListener {}
    unsafe impl Sync for IpcListener {}

    impl IpcListener {
        pub fn bind(endpoint: &str) -> io::Result<Self> {
            let full = normalize_pipe_name(endpoint);
            let pipe_wide = to_wide_nul(&full);
            let sd = OwnedSecurityDescriptor::from_sddl(PIPE_SDDL)?;
            // Pre-create the first listening instance so clients can connect immediately.
            let first = create_pipe_instance(&pipe_wide, &sd)?;
            Ok(Self {
                pipe_wide,
                sd,
                next_handle: std::sync::Mutex::new(Some(first)),
            })
        }

        pub fn accept(&self) -> io::Result<IpcStream> {
            let h = {
                let mut guard = self.next_handle.lock().unwrap_or_else(|e| e.into_inner());
                match guard.take() {
                    Some(existing) => existing,
                    None => create_pipe_instance(&self.pipe_wide, &self.sd)?,
                }
            };

            // SAFETY: `h` is a valid server-side Named Pipe handle.
            let connected = unsafe { ConnectNamedPipe(h, ptr::null_mut()) };
            if connected == 0 {
                // SAFETY: Reading Win32 thread-local last error right after failed Win32 call.
                let err = unsafe { GetLastError() };
                if err != ERROR_PIPE_CONNECTED {
                    unsafe {
                        CloseHandle(h);
                    }
                    return Err(io::Error::from_raw_os_error(err as i32));
                }
            }

            // Immediately create the next waiting pipe instance before returning so
            // concurrent clients never see ERROR_PIPE_BUSY between accepts.
            if let Ok(next) = create_pipe_instance(&self.pipe_wide, &self.sd) {
                let mut guard = self.next_handle.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some(next);
            }

            Ok(IpcStream(h))
        }

        pub fn cleanup(&self) {
            let mut guard = self.next_handle.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(h) = guard.take() {
                // SAFETY: Closing owned handle on shutdown.
                unsafe {
                    CloseHandle(h);
                }
            }
        }
    }

    impl Drop for IpcListener {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    pub struct IpcStream(Handle);

    // SAFETY: Each connected Named Pipe handle is owned exclusively by a single client thread.
    unsafe impl Send for IpcStream {}

    impl Read for IpcStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut read_bytes: Dword = 0;
            let len = buf.len().min(Dword::MAX as usize) as Dword;
            // SAFETY: `self.0` is an open Named Pipe handle and `buf` is valid for `len` bytes.
            let ok = unsafe {
                ReadFile(
                    self.0,
                    buf.as_mut_ptr().cast::<c_void>(),
                    len,
                    &mut read_bytes,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err == ERROR_BROKEN_PIPE {
                    return Ok(0);
                }
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            Ok(read_bytes as usize)
        }
    }

    impl Write for IpcStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut written: Dword = 0;
            let len = buf.len().min(Dword::MAX as usize) as Dword;
            // SAFETY: `self.0` is an open Named Pipe handle and `buf` is valid for `len` bytes.
            let ok = unsafe {
                WriteFile(
                    self.0,
                    buf.as_ptr().cast::<c_void>(),
                    len,
                    &mut written,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(written as usize)
        }

        fn flush(&mut self) -> io::Result<()> {
            // SAFETY: `self.0` is a valid Named Pipe handle.
            unsafe {
                let _ = FlushFileBuffers(self.0);
            }
            Ok(())
        }
    }

    impl Drop for IpcStream {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: Flushing, disconnecting, and closing owned server pipe handle.
                unsafe {
                    let _ = FlushFileBuffers(self.0);
                    let _ = DisconnectNamedPipe(self.0);
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub fn wake_listener(endpoint: &str) {
        let full = normalize_pipe_name(endpoint);
        let wide = to_wide_nul(&full);
        // SAFETY: Best-effort client connect to unblock ConnectNamedPipe on shutdown.
        unsafe {
            let h = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null_mut(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            );
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                CloseHandle(h);
            }
        }
    }

    /// Attach the daemon process to a Job Object with `KILL_ON_JOB_CLOSE` so child
    /// `llama-server.exe` processes never outlive `linuxime-daemon.exe` if killed abruptly.
    pub fn setup_process_job() {
        // SAFETY: Standard Win32 Job Object setup; intentionally leaked for process lifetime.
        unsafe {
            let job = CreateJobObjectW(ptr::null_mut(), ptr::null());
            if job.is_null() {
                return;
            }
            let mut info: JobObjectExtendedLimitInformation = std::mem::zeroed();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFO_CLASS,
                (&raw const info).cast::<c_void>(),
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as Dword,
            );
            if ok != 0 {
                let _ = AssignProcessToJobObject(job, GetCurrentProcess());
            } else {
                CloseHandle(job);
            }
        }
    }

    #[cfg(test)]
    pub fn connect_client(endpoint: &str) -> io::Result<std::fs::File> {
        use std::os::windows::io::FromRawHandle;
        let full = normalize_pipe_name(endpoint);
        let wide = to_wide_nul(&full);
        // SAFETY: Opens existing Named Pipe for read/write and wraps owned handle in File.
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null_mut(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { std::fs::File::from_raw_handle(h) })
    }
}

pub use imp::{IpcListener, IpcStream, setup_process_job, wake_listener};

pub fn default_endpoint() -> String {
    #[cfg(windows)]
    {
        if let Ok(pipe) = std::env::var("KOTOHA_PIPE") {
            if !pipe.is_empty() {
                return imp::normalize_pipe_name(&pipe);
            }
        }
        r"\\.\pipe\kotoha-ime".to_string()
    }
    #[cfg(not(windows))]
    {
        if let Ok(sock) = std::env::var("LINUXIME_SOCKET") {
            if !sock.is_empty() {
                return sock;
            }
        }
        if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
            PathBuf::from(xdg)
                .join("linuxime.sock")
                .to_string_lossy()
                .into_owned()
        } else {
            "/tmp/linuxime.sock".to_string()
        }
    }
}

pub fn default_memory_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local).join("kotoha").join("memory.tsv");
        }
        PathBuf::from("memory.tsv")
    }
    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home).join(".local/share/linuxime/memory.tsv")
        } else {
            PathBuf::from("memory.tsv")
        }
    }
}

pub fn default_user_dict_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("kotoha").join("user_dict.tsv");
        }
        PathBuf::from("user_dict.tsv")
    }
    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home).join(".config/linuxime/user_dict.tsv")
        } else {
            PathBuf::from("user_dict.tsv")
        }
    }
}

pub fn default_config_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("kotoha").join("config.toml");
        }
        PathBuf::from("config.toml")
    }
    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home).join(".config/linuxime/config.toml")
        } else {
            PathBuf::from("config.toml")
        }
    }
}

/// Resolve a relative data/model/binary asset path from CWD, or relative to the
/// executable directory (and its ancestor repo root if launched from `target/release`).
pub fn resolve_asset_path(rel: PathBuf) -> PathBuf {
    if rel.is_absolute() || rel.exists() {
        return rel;
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent();
        for _ in 0..4 {
            let Some(base) = dir else { break };
            let candidate = base.join(&rel);
            if candidate.exists() {
                return candidate;
            }
            dir = base.parent();
        }
    }
    rel
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::thread;

    #[test]
    fn windows_named_pipe_roundtrip_with_appcontainer_acl() {
        let endpoint = format!(r"\\.\pipe\kotoha-test-{}", std::process::id());
        let listener = IpcListener::bind(&endpoint).expect("bind named pipe with AppContainer ACL");
        let ep_client = endpoint.clone();
        let server = thread::spawn(move || {
            let stream = listener.accept().expect("accept client");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("read request");
            assert_eq!(line.trim(), r#"{"op":"ping"}"#);
            reader
                .get_mut()
                .write_all(b"{\"ok\":true,\"pong\":true}\n")
                .expect("write reply");
            reader.get_mut().flush().expect("flush reply");
            listener.cleanup();
        });

        let mut client = imp::connect_client(&ep_client).expect("connect client");
        client
            .write_all(b"{\"op\":\"ping\"}\n")
            .expect("client write");
        client.flush().expect("client flush");
        let mut reader = BufReader::new(client);
        let mut resp = String::new();
        reader.read_line(&mut resp).expect("client read");
        assert_eq!(resp.trim(), r#"{"ok":true,"pong":true}"#);
        server.join().expect("server thread joined");
    }
}

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use windows::Win32::{
    Foundation::{
        ERROR_INSUFFICIENT_BUFFER, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE,
        HLOCAL, LocalFree,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_NOWAIT,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_WAIT, SetNamedPipeHandleState,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};
use windows::core::{HSTRING, PWSTR};

fn name() -> io::Result<String> {
    let profile = dirs::data_local_dir().ok_or(io::Error::other("Local AppData unavailable"))?;
    let hash = Sha256::digest(profile.as_os_str().as_encoded_bytes());
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(r"\\.\pipe\nimbra-mcp-{hex}"))
}

pub(super) struct Listener(File);

fn user_sid() -> io::Result<String> {
    let mut handle = HANDLE::default();
    // SAFETY: The current process pseudo-handle is valid and handle is an out-parameter.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) }.map_err(to_io)?;
    // SAFETY: OpenProcessToken returned a live handle owned by this process.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let token = HANDLE(handle.as_raw_handle());
    let mut len = 0;
    // SAFETY: A null buffer of size zero requests the necessary allocation size.
    let size = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut len) };
    if !matches!(size, Err(error) if error.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult())
        || (len as usize) < size_of::<TOKEN_USER>()
    {
        return Err(io::Error::other(
            "Cannot size the current user's security identifier",
        ));
    }
    let mut buffer = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
    let mut sid = PWSTR::null();
    // SAFETY: The initialized storage is aligned for TOKEN_USER and has at least len bytes.
    // Its embedded user SID is valid until the buffer is dropped.
    unsafe {
        let data = buffer.as_mut_ptr();
        GetTokenInformation(token, TokenUser, Some(data.cast()), len, &mut len).map_err(to_io)?;
        ConvertSidToStringSidW((*data.cast::<TOKEN_USER>()).User.Sid, &mut sid).map_err(to_io)?;
        let sid_string = sid.to_string().map_err(io::Error::other);
        LocalFree(Some(HLOCAL(sid.as_ptr().cast())));
        sid_string
    }
}

impl Listener {
    pub(super) fn bind() -> io::Result<Self> {
        let name = HSTRING::from(name()?);
        let sddl = HSTRING::from(format!("D:P(A;;GA;;;{})", user_sid()?));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: The SDDL string is NUL terminated and descriptor is an out-parameter.
        unsafe {
            // A protected DACL granting access to the actual user SID.
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &sddl,
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }
        .map_err(to_io)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: The name and descriptor stay alive for the call. The handle is owned
        // by the File below and the descriptor is always freed after the call.
        let handle = unsafe {
            CreateNamedPipeW(
                &name,
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                64 * 1024,
                1000,
                Some(&attributes),
            )
        };
        let open = if handle.is_invalid() {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: A valid, owned synchronous pipe handle.
            Ok(Self(unsafe { File::from_raw_handle(handle.0) }))
        };
        // SAFETY: ConvertStringSecurityDescriptor allocated this descriptor with LocalAlloc.
        unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
        open
    }

    pub(super) fn accept(&mut self) -> io::Result<Stream> {
        let handle = HANDLE(self.0.as_raw_handle());
        // SAFETY: The handle is valid and PIPE_WAIT makes this a synchronous call.
        unsafe { SetNamedPipeHandleState(handle, Some(&PIPE_WAIT), None, None) }.map_err(to_io)?;
        // A client may have opened the pipe after CreateNamedPipe/DisconnectNamedPipe.
        loop {
            match unsafe { ConnectNamedPipe(handle, None) } {
                Ok(()) => break,
                Err(error) if error.code() == ERROR_PIPE_CONNECTED.to_hresult() => break,
                Err(error) if error.code() == ERROR_NO_DATA.to_hresult() => {
                    // This client disconnected before the accept call.
                    unsafe { DisconnectNamedPipe(handle) }.map_err(to_io)?;
                }
                Err(error) => return Err(to_io(error)),
            }
        }
        Stream::new(self.0.try_clone()?, true)
    }
}

pub(super) struct Stream {
    file: File,
    server: bool,
    deadline: Instant,
}

impl Stream {
    pub(super) fn connect() -> io::Result<Self> {
        let name = name()?;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            // Prevent the pipe server from impersonating the calling assistant process.
            .security_qos_flags(SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0);
        loop {
            match options.open(&name) {
                Ok(file) => return Self::new(file, false),
                Err(error)
                    if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32)
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn new(file: File, server: bool) -> io::Result<Self> {
        let stream = Self {
            file,
            server,
            deadline: Instant::now(),
        };
        // SAFETY: SetNamedPipeHandleState only updates the valid handle's wait mode.
        unsafe {
            SetNamedPipeHandleState(
                HANDLE(stream.file.as_raw_handle()),
                Some(&PIPE_NOWAIT),
                None,
                None,
            )
        }
        .map_err(to_io)?;
        Ok(stream)
    }

    pub(super) fn timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.deadline = Instant::now() + timeout;
        Ok(())
    }

    fn transfer(
        &mut self,
        mut operation: impl FnMut(&mut File) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            if Instant::now() >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match operation(&mut self.file) {
                Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA.0 as i32) => {}
                result => return result,
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if self.server {
            // SAFETY: The owned handle is still live. The listener retains its copy.
            let _ = unsafe { DisconnectNamedPipe(HANDLE(self.file.as_raw_handle())) };
        }
    }
}

impl Read for Stream {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.transfer(|file| file.read(bytes))
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.transfer(|file| match file.write(bytes) {
            Ok(0) if !bytes.is_empty() => Err(io::Error::from_raw_os_error(ERROR_NO_DATA.0 as i32)),
            result => result,
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        // The protocol sends an acknowledgment so FlushFileBuffers cannot block the broker.
        Ok(())
    }
}

fn to_io(error: windows::core::Error) -> io::Error {
    io::Error::other(error)
}

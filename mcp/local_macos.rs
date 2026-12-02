use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn directory() -> io::Result<PathBuf> {
    let directory = std::env::temp_dir().join("nimbra-mcp");
    let metadata = fs::symlink_metadata(&directory)?;
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid has no arguments or preconditions.
    let user = unsafe { geteuid() };
    if !metadata.is_dir() || metadata.uid() != user || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "Nimbra MCP endpoint directory must be private",
        ));
    }
    Ok(directory)
}

pub(super) struct Listener {
    path: PathBuf,
    socket: UnixListener,
    _lock: File,
}

impl Listener {
    pub(super) fn bind() -> io::Result<Self> {
        let path = std::env::temp_dir().join("nimbra-mcp");
        match DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let directory = directory()?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(directory.join("lock"))?;
        lock.try_lock()?;
        let path = directory.join("bridge.sock");
        // The lock spans the listener lifetime, including removal after a crash.
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let socket = UnixListener::bind(&path)?;
        Ok(Self {
            path,
            socket,
            _lock: lock,
        })
    }

    pub(super) fn accept(&mut self) -> io::Result<Stream> {
        loop {
            match self.socket.accept() {
                Ok((stream, _)) => return Ok(Stream::new(stream)),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(super) struct Stream {
    socket: UnixStream,
    deadline: Instant,
}

impl Stream {
    fn new(socket: UnixStream) -> Self {
        Self {
            socket,
            deadline: Instant::now(),
        }
    }

    pub(super) fn connect() -> io::Result<Self> {
        UnixStream::connect(directory()?.join("bridge.sock")).map(Self::new)
    }

    pub(super) fn timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.deadline = Instant::now() + timeout;
        Ok(())
    }

    fn remaining(&self) -> io::Result<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(remaining)
    }
}

impl Read for Stream {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(bytes)
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

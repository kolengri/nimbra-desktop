use std::io::{self, BufReader, Read as _, Write as _};
use std::sync::mpsc;
use std::time::Duration;

use super::protocol::{Envelope, MAX_REPLY, MAX_REQUEST, Reply, read_frame, write_frame};

#[cfg(target_os = "macos")]
#[path = "local_macos.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "local_windows.rs"]
mod platform;

const IO_TIMEOUT: Duration = Duration::from_secs(3);
const CALL_TIMEOUT: Duration = Duration::from_secs(45);

pub(crate) struct Incoming {
    pub(crate) envelope: Envelope,
    pub(crate) respond: mpsc::SyncSender<Reply>,
}

pub(crate) fn listen() -> io::Result<futures::channel::mpsc::Receiver<Incoming>> {
    let (mut deliver, receive) = futures::channel::mpsc::channel(0);
    // Bind before returning so an endpoint collision is reported to the app.
    let mut listener = platform::Listener::bind()?;
    std::thread::Builder::new()
        .name("nimbra-mcp".into())
        .spawn(move || {
            while let Ok(mut stream) = listener.accept() {
                let _ = transact(&mut stream, |envelope| {
                    let (respond, receive) = mpsc::sync_channel(1);
                    if deliver.try_send(Incoming { envelope, respond }).is_err() {
                        return Reply::error("Nimbra is unavailable. Try again.");
                    }
                    receive.recv_timeout(CALL_TIMEOUT).unwrap_or_else(|_| {
                        Reply::error("Nimbra did not finish this request in time.")
                    })
                });
            }
        })?;
    Ok(receive)
}

fn transact(
    stream: &mut platform::Stream,
    dispatch: impl FnOnce(Envelope) -> Reply,
) -> io::Result<()> {
    stream.timeout(IO_TIMEOUT)?;
    let mut io = BufReader::new(stream);
    let Some(frame) = read_frame(&mut io, MAX_REQUEST)? else {
        return Ok(());
    };
    let envelope = serde_json::from_slice(&frame)?;
    let reply = dispatch(envelope);
    io.get_mut().timeout(IO_TIMEOUT)?;
    write_frame(io.get_mut(), &reply, MAX_REPLY)?;
    // The Windows server end disconnects after this call. Wait for receipt so the
    // kernel does not discard an unread reply on disconnect, with a bounded wait.
    let _ = io.read_exact(&mut [0]);
    Ok(())
}

pub(super) fn request(envelope: &Envelope) -> Reply {
    exchange(envelope).unwrap_or_else(|_| {
        Reply::error("Cannot reach Nimbra. Open the desktop app and try again.")
    })
}

fn exchange(envelope: &Envelope) -> io::Result<Reply> {
    let mut stream = platform::Stream::connect()?;
    stream.timeout(IO_TIMEOUT)?;
    write_frame(&mut stream, envelope, MAX_REQUEST)?;
    stream.timeout(CALL_TIMEOUT + IO_TIMEOUT)?;
    let mut io = BufReader::new(stream);
    let frame = read_frame(&mut io, MAX_REPLY)?.ok_or(io::ErrorKind::UnexpectedEof)?;
    let reply = serde_json::from_slice(&frame)?;
    let _ = io.get_mut().write_all(&[0]);
    Ok(reply)
}

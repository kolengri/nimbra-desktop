//! One short-lived browser return to a visible workspace window.

use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const PATH: &str = "/nimbra/oauth/complete";
const LIFETIME: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_millis(25);
const REQUEST_TIME: Duration = Duration::from_secs(2);
const MAX_HEADERS: usize = 8192;
const MAX_INVALID_REQUESTS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Resource {
    Mail,
    Calendar,
}

impl Resource {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "mail" => Some(Self::Mail),
            "calendar" => Some(Self::Calendar),
            _ => None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Mail => "mail",
            Self::Calendar => "calendar",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Provider {
    Google,
    Microsoft,
}

impl Provider {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "google" => Some(Self::Google),
            "microsoft" => Some(Self::Microsoft),
            _ => None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Microsoft => "microsoft",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Target {
    pub resource: Resource,
    pub provider: Provider,
}

pub(super) enum Outcome {
    Receipt(String),
    Cancelled,
}

pub(super) struct ProviderReturn {
    pub outcome: Outcome,
    pub attempt: Option<String>,
}

pub(super) struct Listener {
    port: u16,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
    expected: Arc<OnceLock<String>>,
}

impl Listener {
    pub(super) fn start(
        target: Target,
        complete: impl FnOnce(ProviderReturn) + Send + 'static,
    ) -> io::Result<Self> {
        Self::start_for(target, LIFETIME, complete)
    }

    fn start_for(
        target: Target,
        lifetime: Duration,
        complete: impl FnOnce(ProviderReturn) + Send + 'static,
    ) -> io::Result<Self> {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = socket.local_addr()?.port();
        if port < 1024 {
            return Err(io::Error::other(
                "Could not reserve a provider return port.",
            ));
        }
        socket.set_nonblocking(true)?;
        let deadline = Instant::now() + lifetime;
        let cancelled = Arc::new(AtomicBool::new(false));
        let running = cancelled.clone();
        let expected = Arc::<OnceLock<String>>::default();
        let attempt = expected.clone();
        thread::Builder::new()
            .name("nimbra-provider-return".into())
            .spawn(move || {
                if let Some(outcome) = listen(socket, port, target, deadline, &running, &attempt) {
                    complete(outcome);
                }
            })?;
        Ok(Self {
            port,
            deadline,
            cancelled,
            expected,
        })
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub(super) fn arm(&self, state: &str) -> bool {
        valid_token(state) && !self.expired() && self.expected.set(state.to_owned()).is_ok()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn listen(
    socket: TcpListener,
    port: u16,
    target: Target,
    deadline: Instant,
    cancelled: &AtomicBool,
    expected: &OnceLock<String>,
) -> Option<ProviderReturn> {
    let host = format!("127.0.0.1:{port}");
    let mut invalid = 0;
    while !cancelled.load(Ordering::Relaxed) && Instant::now() < deadline {
        match socket.accept() {
            Ok((mut stream, peer)) => {
                if !peer.ip().is_loopback() {
                    continue;
                }
                let request_deadline = deadline.min(Instant::now() + REQUEST_TIME);
                let outcome = read_headers(&mut stream, request_deadline, cancelled)
                    .and_then(|headers| parse(&headers, &host, target));
                if cancelled.load(Ordering::Relaxed) || Instant::now() >= deadline {
                    return None;
                }
                // Release the listening socket before reporting a valid return.
                if let Some(outcome) = outcome {
                    if !expected
                        .get()
                        .is_some_and(|state| outcome.attempt.as_ref() == Some(state))
                    {
                        // A browser can finish an older flow after this port was reused.
                        // Only malformed requests spend the listener's rejection budget.
                        reply(&mut stream, deadline, false);
                        continue;
                    }
                    drop(socket);
                    reply(&mut stream, deadline, true);
                    return Some(outcome);
                }
                reply(&mut stream, deadline, false);
                invalid += 1;
                if invalid == MAX_INVALID_REQUESTS {
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    None
}

fn read_headers(
    stream: &mut TcpStream,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Option<Vec<u8>> {
    stream.set_nonblocking(false).ok()?;
    let mut headers = Vec::new();
    let mut chunk = [0; 1024];
    while headers.len() < MAX_HEADERS && !cancelled.load(Ordering::Relaxed) {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        if remaining.is_zero() {
            return None;
        }
        stream.set_read_timeout(Some(POLL.min(remaining))).ok()?;
        let limit = chunk.len().min(MAX_HEADERS - headers.len());
        let count = match stream.read(&mut chunk[..limit]) {
            Ok(0) => return None,
            Ok(count) => count,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(_) => return None,
        };
        let scan_from = headers.len().saturating_sub(3);
        headers.extend_from_slice(&chunk[..count]);
        if let Some(end) = headers[scan_from..]
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
        {
            headers.truncate(scan_from + end);
            return Some(headers);
        }
    }
    None
}

fn valid_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn parse(headers: &[u8], host: &str, target: Target) -> Option<ProviderReturn> {
    let headers = std::str::from_utf8(headers).ok()?;
    let mut lines = headers.split("\r\n");
    let mut request = lines.next()?.split(' ');
    if request.next()? != "GET" {
        return None;
    }
    let (path, query) = request.next()?.split_once('?')?;
    if path != PATH || request.next()? != "HTTP/1.1" || request.next().is_some() {
        return None;
    }

    let mut saw_host = false;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&b))
            || value.bytes().any(|b| b.is_ascii_control() && b != b'\t')
        {
            return None;
        }
        if name.eq_ignore_ascii_case("host") {
            if saw_host || value.trim_matches([' ', '\t']) != host {
                return None;
            }
            saw_host = true;
        }
    }
    if !saw_host {
        return None;
    }

    let (mut resource, mut provider, mut outcome) = (None, None, None);
    let mut attempt = None;
    for parameter in query.split('&') {
        let (name, value) = parameter.split_once('=')?;
        match name {
            "resource" if resource.is_none() => resource = Some(Resource::parse(value)?),
            "provider" if provider.is_none() => provider = Some(Provider::parse(value)?),
            "attempt" if attempt.is_none() && valid_token(value) => {
                attempt = Some(value.to_owned())
            }
            "receipt" if outcome.is_none() && valid_token(value) => {
                outcome = Some(Outcome::Receipt(value.to_owned()));
            }
            "cancelled" if outcome.is_none() && value == "1" => outcome = Some(Outcome::Cancelled),
            _ => return None,
        }
    }
    (resource == Some(target.resource) && provider == Some(target.provider)).then_some(
        ProviderReturn {
            outcome: outcome?,
            attempt,
        },
    )
}

fn reply(stream: &mut TcpStream, deadline: Instant, accepted: bool) {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return;
    };
    if remaining.is_zero() || stream.set_write_timeout(Some(POLL.min(remaining))).is_err() {
        return;
    }
    let (status, body) = if accepted {
        (
            "200 OK",
            "Return to Nimbra to continue. You can close this tab.",
        )
    } else {
        (
            "400 Bad Request",
            "This is not a valid Nimbra sign-in return.",
        )
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\nX-Content-Type-Options: nosniff\r\n\r\n{body}",
        body.len(),
    );
    let _ = stream.write_all(response.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::SocketAddr, sync::mpsc};

    const TARGET: Target = Target {
        resource: Resource::Mail,
        provider: Provider::Google,
    };
    const RECEIPT: &str = "0123456789_abcdefghijklmnopqrstuvwxyz-ABCDE";
    const ATTEMPT: &str = "9876543210-abcdefghijklmnopqrstuvwxyz_ABCDE";
    const TEST_WAIT: Duration = Duration::from_secs(3);

    fn start(target: Target, duration: Duration) -> (Listener, mpsc::Receiver<ProviderReturn>) {
        let (send, receive) = mpsc::channel();
        let listener = Listener::start_for(target, duration, move |outcome| {
            let _ = send.send(outcome);
        })
        .unwrap();
        (listener, receive)
    }

    fn send(port: u16, request: &str) -> String {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut stream = TcpStream::connect_timeout(&address, TEST_WAIT).unwrap();
        assert_eq!(stream.peer_addr().unwrap(), address);
        stream.set_read_timeout(Some(TEST_WAIT)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn loopback_returns_one_receipt_without_echoing_it() {
        let (listener, receive) = start(TARGET, TEST_WAIT);
        let port = listener.port();
        assert!(port >= 1024);
        let callback = |attempt: &str| {
            format!(
                "GET {PATH}?resource=mail&provider=google&receipt={RECEIPT}{attempt} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            )
        };
        assert!(send(port, &callback(&format!("&attempt={ATTEMPT}"))).starts_with("HTTP/1.1 400"));
        assert!(listener.arm(ATTEMPT));
        assert!(!listener.arm(RECEIPT));
        assert!(send(port, &callback("")).starts_with("HTTP/1.1 400"));
        for _ in 0..MAX_INVALID_REQUESTS {
            assert!(
                send(port, &callback(&format!("&attempt={RECEIPT}"))).starts_with("HTTP/1.1 400")
            );
        }
        let response = send(port, &callback(&format!("&attempt={ATTEMPT}")));
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("Cache-Control: no-store"));
        assert!(response.contains("Referrer-Policy: no-referrer"));
        assert!(!response.contains(RECEIPT));
        assert!(!response.contains(ATTEMPT));
        assert!(!response.contains("Location:"));
        assert!(
            matches!(receive.recv_timeout(TEST_WAIT), Ok(ProviderReturn { outcome: Outcome::Receipt(value), attempt: Some(state) }) if value == RECEIPT && state == ATTEMPT)
        );
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    }

    #[test]
    fn rejects_wrong_browser_request_then_accepts_exact_cancellation() {
        let target = Target {
            resource: Resource::Calendar,
            provider: Provider::Microsoft,
        };
        let (listener, receive) = start(target, TEST_WAIT);
        assert!(listener.arm(RECEIPT));
        let port = listener.port();
        let host = format!("Host: 127.0.0.1:{port}");
        let query = "resource=calendar&provider=microsoft&cancelled=1";
        let rejects = [
            format!("GET {PATH}?{query} HTTP/1.1\r\nHost: localhost:{port}"),
            format!("GET {PATH}?{query} HTTP/1.1\r\n{host}\r\n{host}"),
            format!("GET {PATH}?{query} HTTP/1.1\r\nAccept: */*"),
            format!("POST {PATH}?{query} HTTP/1.1\r\n{host}"),
            format!("GET {PATH}/?{query} HTTP/1.1\r\n{host}"),
            format!("GET http://127.0.0.1:{port}{PATH}?{query} HTTP/1.1\r\n{host}"),
            format!("GET {PATH}?resource=mail&provider=microsoft&cancelled=1 HTTP/1.1\r\n{host}"),
            format!("GET {PATH}?resource=calendar&provider=google&cancelled=1 HTTP/1.1\r\n{host}"),
            format!("GET {PATH}?{query}&resource=calendar HTTP/1.1\r\n{host}"),
            format!("GET {PATH}?{query}&receipt={RECEIPT} HTTP/1.1\r\n{host}"),
            format!(
                "GET {PATH}?resource=calendar&provider=microsoft&receipt=not-valid HTTP/1.1\r\n{host}"
            ),
            format!("GET {PATH}?{query}&attempt=short HTTP/1.1\r\n{host}"),
            format!("GET {PATH}?{query}&attempt={RECEIPT}&attempt={RECEIPT} HTTP/1.1\r\n{host}"),
            format!(
                "GET {PATH}?{query}&attempt={}+ HTTP/1.1\r\n{host}",
                &RECEIPT[1..]
            ),
            format!("GET {PATH}?{query}&next=https://example.invalid HTTP/1.1\r\n{host}"),
        ];
        for request in rejects {
            let request = if request.contains("&attempt=") {
                request
            } else {
                request.replacen(" HTTP/1.1", &format!("&attempt={RECEIPT} HTTP/1.1"), 1)
            };
            let response = send(port, &(request + "\r\n\r\n"));
            assert!(response.starts_with("HTTP/1.1 400 Bad Request"));
        }
        assert!(matches!(receive.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let response = send(
            port,
            &format!("GET {PATH}?{query}&attempt={RECEIPT} HTTP/1.1\r\n{host}\r\n\r\n"),
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(matches!(
            receive.recv_timeout(TEST_WAIT),
            Ok(ProviderReturn { outcome: Outcome::Cancelled, attempt: Some(value) }) if value == RECEIPT
        ));
    }

    #[test]
    fn drops_socket_on_expiry_replacement_or_invalid_request_budget() {
        let (listener, receive) = start(TARGET, Duration::from_millis(75));
        assert!(matches!(
            receive.recv_timeout(TEST_WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        assert!(listener.expired());
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, listener.port())).is_err());

        let (listener, receive) = start(TARGET, TEST_WAIT);
        let port = listener.port();
        let _incomplete = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        drop(listener);
        assert!(matches!(
            receive.recv_timeout(TEST_WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());

        let (listener, receive) = start(TARGET, TEST_WAIT);
        let port = listener.port();
        for _ in 0..MAX_INVALID_REQUESTS {
            let response = send(
                port,
                &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
            );
            assert!(response.starts_with("HTTP/1.1 400 Bad Request"));
        }
        assert!(matches!(
            receive.recv_timeout(TEST_WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    }
}

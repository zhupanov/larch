//! A scripted loopback GitLab for adapter tests. Its answers follow GitLab's
//! REST v4 and GraphQL API documentation; nothing here talks to a live GitLab.

use std::{
    fmt::Write as _,
    io::{ErrorKind, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const ACCEPT_TIMEOUT: Duration = Duration::from_secs(10);

/// One scripted request and its answer. `@BASE@` in headers and body expands
/// to the fake's base URL.
pub(super) struct Exchange {
    method: &'static str,
    target: String,
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Exchange {
    pub(super) fn new(method: &'static str, target: &str, status: u16, body: &str) -> Self {
        Self {
            method,
            target: target.to_owned(),
            status,
            headers: Vec::new(),
            body: body.to_owned(),
        }
    }

    pub(super) fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

/// One request the fake received.
#[derive(Clone, Debug)]
pub(super) struct Recorded {
    pub(super) method: String,
    pub(super) target: String,
    pub(super) authorization: Option<String>,
    pub(super) body: String,
}

pub(super) struct FakeGitLab {
    base: String,
    handle: JoinHandle<Vec<Recorded>>,
    expected: Vec<(String, String)>,
}

impl FakeGitLab {
    pub(super) fn start(exchanges: Vec<Exchange>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake GitLab");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let expected = exchanges
            .iter()
            .map(|exchange| (exchange.method.to_owned(), exchange.target.clone()))
            .collect();
        let served_base = base.clone();
        let handle = thread::spawn(move || serve(&listener, exchanges, &served_base));
        Self {
            base,
            handle,
            expected,
        }
    }

    pub(super) fn base(&self) -> &str {
        &self.base
    }

    /// Wait for the script to finish and check every request's method and target.
    pub(super) fn finish(self) -> Vec<Recorded> {
        let recorded = self.handle.join().expect("fake GitLab thread");
        let actual: Vec<(String, String)> = recorded
            .iter()
            .map(|request| (request.method.clone(), request.target.clone()))
            .collect();
        assert_eq!(actual, self.expected, "fake GitLab request sequence");
        recorded
    }
}

fn serve(listener: &TcpListener, exchanges: Vec<Exchange>, base: &str) -> Vec<Recorded> {
    let mut recorded = Vec::new();
    for exchange in exchanges {
        let Some(mut stream) = accept(listener) else {
            break;
        };
        let Some(request) = read_request(&mut stream) else {
            break;
        };
        recorded.push(request);
        let body = exchange.body.replace("@BASE@", base);
        let mut response = format!(
            "HTTP/1.1 {} Fake\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            exchange.status,
            body.len()
        );
        for (name, value) in &exchange.headers {
            let _ = write!(response, "{name}: {}\r\n", value.replace("@BASE@", base));
        }
        response.push_str("\r\n");
        response.push_str(&body);
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    }
    recorded
}

fn accept(listener: &TcpListener) -> Option<TcpStream> {
    let started = Instant::now();
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).ok()?;
                stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
                return Some(stream);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                if started.elapsed() > ACCEPT_TIMEOUT {
                    return None;
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return None,
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Recorded> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?.to_owned();
    let target = request_line.next()?.to_owned();
    let mut content_length = 0;
    let mut authorization = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => content_length = value.trim().parse().ok()?,
            "authorization" => authorization = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    while buffer.len() < header_end + content_length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body = String::from_utf8_lossy(&buffer[header_end..]).into_owned();
    Some(Recorded {
        method,
        target,
        authorization,
        body,
    })
}

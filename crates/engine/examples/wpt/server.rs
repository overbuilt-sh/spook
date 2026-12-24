//! Serves a checkout on this machine only, like the server of the tests does.
//! That one is slow, so it only gets the requests that need Python:
//! <https://web-platform-tests.org/writing-tests/server-features.html>

use crate::http2::{self, Behind};
use crate::list::metadata;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use spook_engine::Url;
use std::error::Error;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Says how the tests went, once they are done.
const REPORT: &str = include_str!("report.js");
/// Asks the runner for the input that tests want.
const DRIVER: &str = include_str!("driver.js");

/// Two for each scheme.
#[derive(Clone, Copy)]
struct Ports {
    http: [u16; 2],
    https: [u16; 2],
    /// This one speaks HTTP/2.
    http2: u16,
}

struct Site {
    root: PathBuf,
    ports: Ports,
    ids: AtomicUsize,
    /// The ports of the server for Python handlers, if that could be started:
    /// for what came over HTTP, over HTTPS, and for WebSockets with ws and wss.
    python: Option<[u16; 4]>,
}

/// Where the server is, and what those who ask it have to trust.
#[derive(Clone)]
pub struct Address {
    pub http: Url,
    pub https: Url,
    pub http2: Url,
    /// In DER form.
    pub certificate: Vec<u8>,
}

/// The names of the machine, which have to be those of the original: tests
/// count on their being different sites, and on neither being trustworthy
/// without encryption as `localhost` is.
const HOST: &str = "web-platform.test";
const OTHER_HOST: &str = "not-web-platform.test";
/// The names that tests use before that of the machine.
const NAMES: [&str; 5] = ["www", "www1", "www2", "xn--n8j6ds53lwwkrqhv28a", "xn--lve-6lad"];

/// All hosts that this serves.
pub fn names() -> Vec<String> {
    let mut names = Vec::new();
    for host in [HOST, OTHER_HOST] {
        names.push(host.to_owned());
        for name in NAMES {
            names.push(format!("{name}.{host}"));
            names.extend(NAMES.map(|outer| format!("{outer}.{name}.{host}")));
        }
    }
    names
}

struct Certificate {
    der: Vec<u8>,
    config: Arc<ServerConfig>,
    /// The key and the certificate as PEM.
    text: String,
}

/// Makes a certificate for this run, and what a server needs to use it.
#[expect(deprecated, reason = "nobody listens in who has a quantum computer")]
fn certify() -> Result<Certificate, Box<dyn Error>> {
    let mut names = names();
    names.push("127.0.0.1".to_owned());
    let made = rcgen::generate_simple_self_signed(names)?;
    let key = PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
    let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key.into())?;
    let text = made.signing_key.serialize_pem() + &made.cert.pem();
    Ok(Certificate { der: made.cert.der().to_vec(), config: Arc::new(config), text })
}

/// Starts the server.
pub fn serve(root: PathBuf) -> Result<Address, Box<dyn Error>> {
    let Certificate { der: certificate, config, text } = certify()?;
    let bind = || TcpListener::bind("127.0.0.1:0");
    let (plain, secure) = ([bind()?, bind()?], [bind()?, bind()?]);
    let port = |listener: &TcpListener| listener.local_addr().map(|address| address.port());
    // Has the requests that came over HTTP/2.
    let (http2, inner) = (bind()?, bind()?);
    let ports = Ports {
        http: [port(&plain[0])?, port(&plain[1])?],
        https: [port(&secure[0])?, port(&secure[1])?],
        http2: port(&http2)?,
    };
    let python = start_python(&root, ports, &text);
    if python.is_none() {
        eprintln!("cannot run Python, so tests that need it will fail");
    }
    let behind = Behind { requests: port(&inner)?, sockets: python.map_or(1, |ports| ports[2]) };
    http2::serve(http2, &config, behind)?;
    let site = Arc::new(Site { root, ports, ids: AtomicUsize::new(0), python });
    let plain = plain.into_iter().map(|listener| (listener, "http", None));
    let secure = secure.into_iter().map(|listener| (listener, "https", Some(config.clone())));
    for (listener, scheme, config) in plain.chain(secure).chain([(inner, "https", None)]) {
        let site = site.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (site, config) = (site.clone(), config.clone());
                std::thread::spawn(move || {
                    stream.set_nodelay(true).ok()?;
                    match config {
                        None => site.talk(stream, scheme),
                        Some(config) => {
                            let connection = ServerConnection::new(config).ok()?;
                            site.talk(StreamOwned::new(connection, stream), scheme)
                        }
                    }
                });
            }
        });
    }
    let url = |scheme: &str, port: u16| Url::parse(&format!("{scheme}://{HOST}:{port}/"));
    Ok(Address {
        http: url("http", ports.http[0])?,
        https: url("https", ports.https[0])?,
        http2: url("https", ports.http2)?,
        certificate,
    })
}

/// Starts `tests/wpt/handlers.py`, which ends together with this process.
fn start_python(root: &Path, ports: Ports, certificate: &str) -> Option<[u16; 4]> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/wpt/handlers.py");
    // Its server only reads certificates from files.
    let file = std::env::temp_dir().join(format!("spook-wpt-{}.pem", std::process::id()));
    std::fs::write(&file, certificate).ok()?;
    let mut process = Command::new("python3")
        .arg(script)
        .arg(root)
        .args(ports.http.iter().chain(&ports.https).chain([&ports.http2]).map(u16::to_string))
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut line = String::new();
    BufReader::new(process.stdout.take()?).read_line(&mut line).ok()?;
    // Closing its input would end it.
    std::mem::forget(process.stdin.take());
    let _ = std::fs::remove_file(file);
    let ports = line.split_whitespace().map(|port| port.parse().ok()).collect::<Option<Vec<u16>>>()?;
    ports.try_into().ok()
}

/// A connection, encrypted or not.
trait Stream: Read + Write {
    /// Says that nothing more comes.
    fn end(&mut self);
    /// Forgets a connection that the other side has closed.
    fn forget(&self);
}

impl Stream for TcpStream {
    fn end(&mut self) {
        let _ = self.shutdown(Shutdown::Both);
    }

    /// Otherwise its port stays taken for half a minute, and with many tests a
    /// system runs out of them.
    fn forget(&self) {
        let _ = socket2::SockRef::from(self).set_linger(Some(Duration::ZERO));
    }
}

impl Stream for StreamOwned<ServerConnection, TcpStream> {
    fn end(&mut self) {
        self.conn.send_close_notify();
        let _ = self.flush();
        self.sock.end();
    }

    fn forget(&self) {
        self.sock.forget();
    }
}

struct Request {
    /// The first line and the headers, for those who understand more.
    head: Vec<u8>,
    body: Vec<u8>,
    method: String,
    url: Url,
    headers: Vec<(String, String)>,
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// What WPT's own server says with a status.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        410 => "Gone",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    }
}

impl Response {
    fn new(status: u16, kind: &str, body: Vec<u8>) -> Self {
        let headers = vec![("Content-Type".to_owned(), kind.to_owned())];
        Self { status, headers, body }
    }

    fn set(&mut self, name: &str, value: &str) {
        self.headers.retain(|(own, _)| !own.eq_ignore_ascii_case(name));
        self.headers.push((name.to_owned(), value.to_owned()));
    }
}

/// Reads a request.
fn receive(reader: &mut BufReader<impl Stream>, scheme: &str) -> Option<Request> {
    let (mut head, mut headers, mut first) = (Vec::new(), Vec::new(), None);
    loop {
        let mut line = Vec::new();
        // The start of an encrypted connection, which this one is not.
        if first.is_none() && reader.fill_buf().ok()?.first() == Some(&0x16) {
            return None;
        }
        reader.read_until(b'\n', &mut line).ok().filter(|count| *count > 0)?;
        let text = String::from_utf8_lossy(&line).trim_end().to_owned();
        if text.is_empty() {
            break;
        }
        let header = text.split_once(':').map(|(name, value)| (name.to_owned(), value.trim().to_owned()));
        // Each connection to the other server is for one request.
        if header.as_ref().is_none_or(|(name, _)| !name.eq_ignore_ascii_case("connection")) {
            head.extend(line);
        }
        match (&first, header) {
            (None, _) => first = Some(text),
            (Some(_), header) => headers.extend(header),
        }
    }
    let header =
        |name: &str| headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
    let length = header("content-length").and_then(|length| length.parse().ok()).unwrap_or(0);
    let mut body = Vec::new();
    reader.take(length).read_to_end(&mut body).ok()?;
    let first = first?;
    let mut words = first.split(' ');
    let method = words.next()?.to_owned();
    let host = header("host").unwrap_or(HOST);
    let url = Url::parse(&format!("{scheme}://{host}")).ok()?.join(words.next()?).ok()?;
    Some(Request { head, body, method, url, headers })
}

impl Site {
    fn talk(&self, stream: impl Stream, scheme: &str) -> Option<()> {
        let mut reader = BufReader::new(stream);
        loop {
            let Some(request) = receive(&mut reader, scheme) else {
                reader.get_ref().forget();
                return None;
            };
            if [".py", ".asis"].iter().any(|end| request.url.path().ends_with(end)) {
                return self.ask_python(&request, reader.get_mut());
            }
            let response =
                self.respond(&request).unwrap_or_else(|| Response::new(404, "text/plain", Vec::new()));
            let mut head = format!("HTTP/1.1 {} {}\r\n", response.status, reason(response.status));
            for (name, value) in &response.headers {
                let _ = write!(head, "{name}: {value}\r\n");
            }
            let has_length = response.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("content-length"));
            if !has_length && !matches!(response.status, 100..200 | 204 | 304) {
                let _ = write!(head, "Content-Length: {}\r\n", response.body.len());
            }
            head.push_str("\r\n");
            // Header values are bytes, which these files write as Latin-1 or UTF-8.
            let mut bytes = head.into_bytes();
            if request.method != "HEAD" {
                bytes.extend_from_slice(&response.body);
            }
            let out = reader.get_mut();
            out.write_all(&bytes).and_then(|()| out.flush()).ok()?;
            if has_length {
                out.end();
                return None;
            }
        }
    }

    /// Lets the other server answer.
    fn ask_python(&self, request: &Request, stream: &mut impl Stream) -> Option<()> {
        let Some(ports) = self.python else {
            return stream
                .write_all(b"HTTP/1.1 500 No Python\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .ok();
        };
        let port = ports[usize::from(request.url.scheme() == "https")];
        let mut other = TcpStream::connect(("127.0.0.1", port)).ok()?;
        // In one piece, or the other side waits for more before it answers.
        other.write_all(&[&request.head[..], b"Connection: close\r\n\r\n", &request.body].concat()).ok()?;
        let mut buffer = [0; 16384];
        // Some answers come in pieces on purpose.
        loop {
            let count = other.read(&mut buffer).ok()?;
            if count == 0 {
                other.forget();
                stream.end();
                return None;
            }
            stream.write_all(&buffer[..count]).and_then(|()| stream.flush()).ok()?;
        }
    }

    fn respond(&self, request: &Request) -> Option<Response> {
        let own = match request.url.path() {
            "/resources/testharnessreport.js" => Some(REPORT),
            "/resources/testdriver-vendor.js" => Some(DRIVER),
            _ => None,
        };
        if let Some(own) = own {
            return Some(Response::new(200, "text/javascript", own.into()));
        }
        // Joining also resolved any "..", so nothing outside the checkout is served.
        let path = match request.url.path() {
            "/resources/WebIDLParser.js" => "/resources/webidl2/lib/webidl2.js",
            path => path,
        };
        let relative = Url::parse(&format!("file://{path}")).ok()?.to_file_path().ok()?;
        let path = self.root.join(relative.strip_prefix("/").ok()?);
        let (file, mut response) = match std::fs::read(&path) {
            Ok(body) => {
                let kind = content_type(path.extension().and_then(|e| e.to_str()).unwrap_or(""));
                (path, Response::new(200, kind, body))
            }
            // Like the usual server, though nobody reads this.
            Err(_) if path.is_dir() => {
                (path.join("index"), Response::new(200, "text/html", b"<!DOCTYPE html>Files".to_vec()))
            }
            Err(_) => {
                let made = worker_script(&path).map(|(file, text)| (file, "text/javascript", text));
                let page =
                    || wrapper(&path, request.url.query()).map(|(file, text)| (file, "text/html", text));
                let (file, kind, text) = made.or_else(page)?;
                (file, Response::new(200, kind, text.into_bytes()))
            }
        };
        self.headers(&file, request, &mut response);
        let query = request.url.query_pairs();
        let pipes: Vec<_> =
            query.filter(|(name, _)| name == "pipe").map(|(_, pipe)| pipe.into_owned()).collect();
        let name = file.file_name()?.to_string_lossy();
        if name.contains(".sub.") && !pipes.iter().any(|pipe| pipe.starts_with("sub")) {
            // Only in markup are values escaped.
            let is_markup =
                [".html", ".htm", ".xht", ".xhtml", ".xml", ".svg"].iter().any(|end| name.ends_with(end));
            response.body = self.substitute(&response.body, request, is_markup);
        }
        for pipe in pipes.iter().flat_map(|pipes| split(pipes, '|')) {
            self.pipe(&pipe, request, &mut response);
        }
        Some(response)
    }

    /// Applies the `.headers` files next to a file.
    fn headers(&self, file: &Path, request: &Request, response: &mut Response) {
        let Some(name) = file.file_name().map(|name| name.to_string_lossy().into_owned()) else { return };
        for name in ["__dir__", &name] {
            for (end, has_values) in [(".headers", false), (".sub.headers", true)] {
                let Ok(mut bytes) = std::fs::read(file.with_file_name(format!("{name}{end}"))) else {
                    continue;
                };
                if has_values {
                    bytes = self.substitute(&bytes, request, false);
                }
                let text = String::from_utf8_lossy(&bytes);
                // Several of the same name in one file are all sent.
                let mut own: Vec<&str> = Vec::new();
                for (name, value) in text.lines().filter_map(|line| line.split_once(':')) {
                    if own.iter().any(|own| own.eq_ignore_ascii_case(name)) {
                        response.headers.push((name.to_owned(), value.trim().to_owned()));
                    } else {
                        response.set(name, value.trim());
                        own.push(name);
                    }
                }
            }
        }
    }

    /// Runs one of the functions of `?pipe=`.
    fn pipe(&self, pipe: &str, request: &Request, response: &mut Response) {
        let (name, arguments) = pipe.split_once('(').unwrap_or((pipe, ""));
        let arguments = split(arguments.strip_suffix(')').unwrap_or(arguments), ',');
        let argument = |at: usize| arguments.get(at).map_or("", |text| text.trim());
        match name.trim() {
            "sub" => response.body = self.substitute(&response.body, request, argument(0) != "none"),
            "status" => response.status = argument(0).parse().unwrap_or(500),
            "header" if argument(2).eq_ignore_ascii_case("true") => {
                response.headers.push((argument(0).to_owned(), argument(1).to_owned()));
            }
            "header" => response.set(argument(0), argument(1)),
            "slice" => {
                let place = |text: &str, other: usize| match text.parse::<isize>() {
                    Ok(at) if at < 0 => response.body.len().saturating_sub(at.unsigned_abs()),
                    Ok(at) => at.unsigned_abs().min(response.body.len()),
                    Err(_) => other,
                };
                let (from, to) = (place(argument(0), 0), place(argument(1), response.body.len()));
                response.body = response.body.get(from..to).unwrap_or_default().to_vec();
            }
            "gzip" => {
                let level = flate2::Compression::default();
                let mut body = Vec::new();
                let mut encoder = flate2::read::GzEncoder::new(response.body.as_slice(), level);
                if std::io::Read::read_to_end(&mut encoder, &mut body).is_ok() {
                    response.set("Content-Encoding", "gzip");
                    response.body = body;
                }
            }
            // Everything arrives at once, but as late as it would have.
            "trickle" => {
                let waits =
                    argument(0).split(':').filter_map(|part| part.strip_prefix('d')?.parse::<f64>().ok());
                std::thread::sleep(Duration::from_secs_f64(waits.sum::<f64>().clamp(0.0, 20.0)));
            }
            _ => {}
        }
    }

    /// Fills in `{{name}}`.
    fn substitute(&self, bytes: &[u8], request: &Request, escape: bool) -> Vec<u8> {
        let mut variables = Vec::new();
        let (mut out, mut rest) = (Vec::new(), bytes);
        while let Some(start) = find(rest, b"{{") {
            let Some(length) = find(&rest[start..], b"}}") else { break };
            out.extend_from_slice(&rest[..start]);
            let name = String::from_utf8_lossy(&rest[start + 2..start + length]);
            let value = self.value(name.trim(), request, &mut variables).unwrap_or_default();
            out.extend_from_slice(if escape { escaped(&value) } else { value }.as_bytes());
            rest = &rest[start + length + 2..];
        }
        out.extend_from_slice(rest);
        out
    }

    fn value(&self, name: &str, request: &Request, variables: &mut Vec<(String, String)>) -> Option<String> {
        if name.starts_with('$') {
            let Some((variable, name)) = name.split_once(':') else {
                return variables.iter().rev().find(|(own, _)| own == name).map(|(_, value)| value.clone());
            };
            let value = self.value(name, request, variables)?;
            variables.push((variable.to_owned(), value.clone()));
            return Some(value);
        }
        let mut parts = name.split(['[', '(', ',']).map(|part| part.trim_end_matches([']', ')']).trim());
        let (name, key, second) = (parts.next()?, parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let url = &request.url;
        let header = |name: &str| {
            request.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
        };
        Some(match name {
            "host" => HOST.into(),
            "domains" => domain(key, HOST),
            "hosts" => domain(second, if key == "alt" { OTHER_HOST } else { HOST }),
            "ports" => match (key, self.python) {
                ("http", _) => self.ports.http[usize::from(second == "1")].to_string(),
                ("h2", _) => self.ports.http2.to_string(),
                ("https", _) => self.ports.https[usize::from(second == "1")].to_string(),
                ("ws", Some(ports)) => ports[2].to_string(),
                ("wss", Some(ports)) => ports[3].to_string(),
                // Nothing answers there.
                _ => "1".into(),
            },
            "location" => {
                let (host, port) = (url.host_str()?, url.port_or_known_default()?);
                match key {
                    "server" => format!("{}://{host}:{port}", url.scheme()),
                    "scheme" => url.scheme().into(),
                    "host" => format!("{host}:{port}"),
                    "hostname" => host.into(),
                    "port" => port.to_string(),
                    "path" | "pathname" => url.path().into(),
                    "query" => format!("?{}", url.query().unwrap_or("")),
                    _ => return None,
                }
            }
            "GET" => url.query_pairs().find(|(name, _)| name == key)?.1.into_owned(),
            "headers" => header(key)?,
            "header_or_default" => header(key).unwrap_or_else(|| second.into()),
            "uuid" => format!("00000000-0000-4000-8000-{:012x}", self.ids.fetch_add(1, Ordering::Relaxed)),
            "url_base" => "/".into(),
            _ => return None,
        })
    }
}

fn domain(name: &str, host: &str) -> String {
    let name = name.replace("天気の良い日", "xn--n8j6ds53lwwkrqhv28a").replace("élève", "xn--lve-6lad");
    if name.is_empty() { host.to_owned() } else { format!("{name}.{host}") }
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|part| part == what)
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

/// Splits at a character that is not in parentheses. A backslash keeps the
/// character after it from meaning anything.
fn split(text: &str, separator: char) -> Vec<String> {
    let (mut parts, mut depth, mut chars) = (vec![String::new()], 0, text.chars());
    while let Some(c) = chars.next() {
        depth += i32::from(c == '(') - i32::from(c == ')');
        let Some(part) = parts.last_mut() else { break };
        match c {
            '\\' if separator == ',' => part.extend(chars.next()),
            '\\' => part.extend(std::iter::once(c).chain(chars.next())),
            c if c == separator && depth == 0 => parts.push(String::new()),
            // The usual server does not need it between functions.
            c if separator == '|' && depth == 0 && c != ')' && part.ends_with(')') => parts.push(c.into()),
            c => part.push(c),
        }
    }
    parts
}

/// Makes the script that runs another one in a worker, and says where that is.
fn worker_script(path: &Path) -> Option<(PathBuf, String)> {
    let name = path.file_name()?.to_str()?;
    let (base, import) = match name.strip_suffix(".any.worker.js") {
        Some(base) => (base, ["importScripts(\"", "\");\n"]),
        None => (name.strip_suffix(".any.worker-module.js")?, ["import \"", "\";\n"]),
    };
    let base = format!("{base}.any.js");
    let file = path.with_file_name(&base);
    let text = String::from_utf8_lossy(&std::fs::read(&file).ok()?).into_owned();
    let quoted = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
    let mut out = String::new();
    if let Some(title) = metadata(&text, "title").next() {
        let _ = writeln!(out, "self.META_TITLE = \"{}\";", quoted(title));
    }
    out.push_str("self.GLOBAL = { isWindow() { return false; }, isWorker() { return true; }, ");
    out.push_str("isShadowRealm() { return false; } };\n");
    let scripts = std::iter::once("/resources/testharness.js").chain(metadata(&text, "script"));
    for script in scripts.chain([base.as_str()]) {
        // A module needs more than a bare name.
        let start = if script.contains('/') || import[0].starts_with("importScripts") { "" } else { "./" };
        let _ = write!(out, "{}{start}{}{}", import[0], quoted(script), import[1]);
    }
    out.push_str("done();\n");
    Some((file, out))
}

/// Makes the page that runs a script, and says where the script is.
fn wrapper(page: &Path, query: Option<&str>) -> Option<(PathBuf, String)> {
    let name = page.file_name()?.to_str()?;
    let (base, kind) = match (name.split_once(".any."), name.strip_suffix(".html")?) {
        (Some((base, end)), _) => (format!("{base}.any.js"), end.strip_suffix("html")?.trim_end_matches('.')),
        (None, base) if base.ends_with(".window") => (format!("{base}.js"), ""),
        (None, base) if base.ends_with(".worker") => (format!("{base}.js"), "worker"),
        _ => return None,
    };
    let file = page.with_file_name(&base);
    let text = String::from_utf8_lossy(&std::fs::read(&file).ok()?).into_owned();
    let mut out = String::from("<!doctype html>\n<meta charset=utf-8>\n");
    if let Some(title) = metadata(&text, "title").next() {
        let _ = writeln!(out, "<title>{}</title>", title.replace('&', "&amp;").replace('<', "&lt;"));
    }
    if metadata(&text, "timeout").any(|timeout| timeout == "long") {
        out.push_str("<meta name=\"timeout\" content=\"long\">\n");
    }
    out.push_str("<script src=\"/resources/testharness.js\"></script>\n");
    out.push_str("<script src=\"/resources/testharnessreport.js\"></script>\n");
    let query = query.map_or(String::new(), |query| format!("?{query}"));
    let script = base.replace(".any.js", ".any.worker.js");
    let module = base.replace(".any.js", ".any.worker-module.js");
    let start = match kind {
        "" => {
            out.push_str(
                "<script>self.GLOBAL = { isWindow() { return true; }, isWorker() { return false; }, ",
            );
            out.push_str("isShadowRealm() { return false; } };</script>\n");
            for script in metadata(&text, "script") {
                let _ = writeln!(out, "<script src=\"{}\"></script>", escaped(script));
            }
            let _ = write!(out, "<div id=log></div>\n<script src=\"{base}\"></script>\n");
            return Some((file, out));
        }
        "worker" => format!("new Worker(\"{script}{query}\")"),
        "worker-module" => format!("new Worker(\"{module}{query}\", {{ type: \"module\" }})"),
        "sharedworker-module" => format!("new SharedWorker(\"{module}{query}\", {{ type: \"module\" }})"),
        "sharedworker" => format!("new SharedWorker(\"{script}{query}\")"),
        "serviceworker" | "serviceworker-module" => {
            let (script, options) = if kind == "serviceworker" {
                (script, "{ scope }")
            } else {
                (module, "{ scope, type: 'module' }")
            };
            let _ = write!(
                out,
                "<div id=log></div>\n<script>\n(async () => {{
                  const scope = 'does/not/exist', container = navigator.serviceWorker;
                  await (await container.getRegistration(scope))?.unregister();
                  const own = await container.register(\"{script}{query}\", {options});
                  fetch_tests_from_worker(own.installing);
                }})();\n</script>\n"
            );
            return Some((file, out));
        }
        // Nothing here has the others.
        kind => format!("(() => {{ throw new Error(\"no {kind}\"); }})()"),
    };
    let _ = write!(out, "<div id=log></div>\n<script>\nfetch_tests_from_worker({start});\n</script>\n");
    Some((file, out))
}

fn content_type(extension: &str) -> &'static str {
    match extension {
        "json" => "application/json",
        "wasm" => "application/wasm",
        "xht" | "xhtm" | "xhtml" => "application/xhtml+xml",
        "xml" => "application/xml",
        "mp3" => "audio/mpeg",
        "oga" => "audio/ogg",
        "wav" => "audio/x-wav",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "css" => "text/css",
        "event_stream" => "text/event-stream",
        "htm" | "html" => "text/html",
        "js" | "mjs" => "text/javascript",
        "txt" | "md" => "text/plain",
        "vtt" => "text/vtt",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

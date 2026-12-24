//! From what scripts give to patterns for each part of an address.

use super::Invalid;
use super::pattern::{Component, Options, Token, TokenKind, escape_pattern, tokenize};
use url::{Url, quirks};

/// The parts of addresses. The indices of the arrays here are theirs.
pub const NAMES: [&str; 8] =
    ["protocol", "username", "password", "hostname", "port", "pathname", "search", "hash"];
pub const PROTOCOL: usize = 0;
const USERNAME: usize = 1;
const PASSWORD: usize = 2;
pub const HOSTNAME: usize = 3;
pub const PORT: usize = 4;
pub const PATHNAME: usize = 5;
pub const SEARCH: usize = 6;
pub const HASH: usize = 7;

const SPECIAL: [&str; 6] = ["http", "https", "ws", "wss", "ftp", "file"];

/// <https://urlpattern.spec.whatwg.org/#dictdef-urlpatterninit>
#[derive(Clone, Debug, Default)]
pub struct Init {
    pub parts: [Option<String>; 8],
    pub base: Option<String>,
}

pub fn is_special(scheme: &str) -> bool {
    SPECIAL.contains(&scheme)
}

/// Whether a protocol could be one of those with hosts and paths.
pub fn may_be_special(protocol: &Component) -> bool {
    SPECIAL.iter().any(|scheme| matches!(protocol.find(scheme, &mut || false), Ok(Some(_))))
}

// Encoding: <https://urlpattern.spec.whatwg.org/#canon-encoding-callbacks>

fn dummy() -> Url {
    Url::parse("https://dummy.invalid/").unwrap()
}

pub fn protocol(text: &str) -> Result<String, Invalid> {
    if text.is_empty() {
        return Ok(String::new());
    }
    let url = Url::parse(&format!("{text}://dummy.invalid/")).map_err(|_| "the protocol is not valid")?;
    Ok(url.scheme().to_owned())
}

pub fn username(text: &str) -> Result<String, Invalid> {
    let mut url = dummy();
    _ = url.set_username(text);
    Ok(url.username().to_owned())
}

pub fn password(text: &str) -> Result<String, Invalid> {
    let mut url = dummy();
    _ = url.set_password(Some(text));
    Ok(url.password().unwrap_or_default().to_owned())
}

pub fn hostname(text: &str) -> Result<String, Invalid> {
    if text.is_empty() {
        return Ok(String::new());
    }
    let mut url = dummy();
    // Everything after these is no host anymore.
    let host = text.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    quirks::set_hostname(&mut url, host).map_err(|()| "the hostname is not valid")?;
    Ok(url.host_str().unwrap_or_default().to_owned())
}

pub fn address(text: &str) -> Result<String, Invalid> {
    let is_part = |c: char| c.is_ascii_hexdigit() || matches!(c, '[' | ']' | ':');
    if text.chars().all(is_part) { Ok(text.to_ascii_lowercase()) } else { Err("the hostname is not valid") }
}

pub fn port(text: &str) -> Result<String, Invalid> {
    port_for(text, "")
}

/// A port, or nothing if it is the usual one.
fn port_for(text: &str, protocol: &str) -> Result<String, Invalid> {
    let text: String = text.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    let digits = text.trim_end_matches(|c: char| !c.is_ascii_digit());
    let digits = &digits[..digits.bytes().take_while(u8::is_ascii_digit).count()];
    if text.is_empty() {
        return Ok(text);
    }
    let port: u16 = digits.trim_start_matches('0').parse().or(match digits {
        "" => Err("the port is not a number"),
        zeros if zeros.bytes().all(|b| b == b'0') => Ok(0),
        _ => Err("the port is too large"),
    })?;
    let usual = match protocol {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => return Ok(port.to_string()),
    };
    Ok(if port == usual { String::new() } else { port.to_string() })
}

pub fn pathname(text: &str) -> Result<String, Invalid> {
    if text.is_empty() {
        return Ok(String::new());
    }
    let mut url = dummy();
    if text.starts_with('/') {
        url.set_path(text);
        return Ok(url.path().to_owned());
    }
    // This may be a piece from the middle, which must not get a slash.
    url.set_path(&format!("/-{text}"));
    Ok(url.path().get(2..).unwrap_or_default().to_owned())
}

/// The path of an address such as `data:`.
pub fn opaque_path(text: &str) -> Result<String, Invalid> {
    let mut out = String::new();
    for c in text.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')) {
        match c {
            '?' | '#' => break,
            ' '..='~' => out.push(c),
            c => c.encode_utf8(&mut [0; 4]).bytes().for_each(|byte| out += &format!("%{byte:02X}")),
        }
    }
    Ok(out)
}

pub fn search(text: &str) -> Result<String, Invalid> {
    let mut url = dummy();
    url.set_query(Some(text));
    Ok(url.query().unwrap_or_default().to_owned())
}

pub fn hash(text: &str) -> Result<String, Invalid> {
    let mut url = dummy();
    url.set_fragment(Some(text));
    Ok(url.fragment().unwrap_or_default().to_owned())
}

/// The parts of an address, without what separates them.
pub fn parts_of(url: &Url) -> [String; 8] {
    [
        url.scheme(),
        url.username(),
        url.password().unwrap_or_default(),
        url.host_str().unwrap_or_default(),
        &url.port().map(|port| port.to_string()).unwrap_or_default(),
        url.path(),
        url.query().unwrap_or_default(),
        url.fragment().unwrap_or_default(),
    ]
    .map(str::to_owned)
}

impl Init {
    fn has(&self, parts: &[usize]) -> bool {
        parts.iter().any(|&part| self.parts[part].is_some())
    }

    /// Fills in what the base has, and encodes everything unless it is for a
    /// pattern. <https://urlpattern.spec.whatwg.org/#process-a-urlpatterninit>
    pub fn complete(&self, is_pattern: bool) -> Result<[Option<String>; 8], Invalid> {
        const BEFORE: [&[usize]; 8] = [
            &[PROTOCOL],
            &[PROTOCOL, HOSTNAME, PORT, USERNAME],
            &[PROTOCOL, HOSTNAME, PORT, USERNAME, PASSWORD],
            &[PROTOCOL, HOSTNAME],
            &[PROTOCOL, HOSTNAME, PORT],
            &[PROTOCOL, HOSTNAME, PORT, PATHNAME],
            &[PROTOCOL, HOSTNAME, PORT, PATHNAME, SEARCH],
            &[PROTOCOL, HOSTNAME, PORT, PATHNAME, SEARCH, HASH],
        ];
        let mut result: [Option<String>; 8] = Default::default();
        let base = match &self.base {
            Some(base) => Some(Url::parse(base).map_err(|_| "the base URL is not valid")?),
            None => None,
        };
        let as_is = |text: String| if is_pattern { escape_pattern(&text) } else { text };
        if let Some(base) = &base {
            for (part, value) in parts_of(base).into_iter().enumerate() {
                let is_skipped = is_pattern && matches!(part, USERNAME | PASSWORD);
                if !is_skipped && !self.has(BEFORE[part]) {
                    result[part] = Some(as_is(value));
                }
            }
        }
        for part in 0..NAMES.len() {
            let Some(own) = &self.parts[part] else { continue };
            let scheme = result[PROTOCOL].clone().unwrap_or_default();
            let mut own = match part {
                PROTOCOL => own.strip_suffix(':').unwrap_or(own),
                SEARCH => own.strip_prefix('?').unwrap_or(own),
                HASH => own.strip_prefix('#').unwrap_or(own),
                _ => own,
            }
            .to_owned();
            if part == PATHNAME
                && let Some(base) = base.as_ref().filter(|base| !base.cannot_be_a_base())
                && !is_absolute(&own, is_pattern)
                && let Some((folder, _)) = as_is(base.path().to_owned()).rsplit_once('/')
            {
                own = format!("{folder}/{own}");
            }
            result[part] = Some(match part {
                _ if is_pattern => own,
                PROTOCOL => protocol(&own)?,
                USERNAME => username(&own)?,
                PASSWORD => password(&own)?,
                HOSTNAME => hostname(&own)?,
                PORT => port_for(&own, &scheme)?,
                PATHNAME if scheme.is_empty() || is_special(&scheme) => pathname(&own)?,
                PATHNAME => opaque_path(&own)?,
                SEARCH => search(&own)?,
                _ => hash(&own)?,
            });
        }
        Ok(result)
    }

    /// <https://urlpattern.spec.whatwg.org/#parse-a-constructor-string>
    pub fn parse(text: &str) -> Result<Self, Invalid> {
        let input: Vec<char> = text.chars().collect();
        let tokens = tokenize(&input, true)?;
        let mut parser = Parser {
            input: &input,
            tokens: &tokens,
            init: Self::default(),
            start: 0,
            at: 0,
            step: 1,
            brackets: 0,
            is_special: false,
            state: State::Init,
        };
        parser.run()?;
        let mut init = parser.init;
        // Whoever names a host means its usual port.
        if init.parts[HOSTNAME].is_some() && init.parts[PORT].is_none() {
            init.parts[PORT] = Some(String::new());
        }
        Ok(init)
    }
}

fn is_absolute(path: &str, is_pattern: bool) -> bool {
    path.starts_with('/') || (is_pattern && (path.starts_with("\\/") || path.starts_with("{/")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Init,
    Authority,
    In(usize),
    Done,
}

struct Parser<'a> {
    input: &'a [char],
    tokens: &'a [Token],
    init: Init,
    /// The token at which the part starts.
    start: usize,
    at: usize,
    step: usize,
    brackets: i32,
    is_special: bool,
    state: State,
}

impl Parser<'_> {
    fn token(&self, index: usize) -> &Token {
        &self.tokens[index.min(self.tokens.len() - 1)]
    }

    /// Whether there is a character that means nothing for patterns.
    fn is(&self, index: usize, value: &str) -> bool {
        let token = self.token(index);
        matches!(token.kind, TokenKind::Char | TokenKind::Escaped | TokenKind::Invalid)
            && token.value == value
    }

    fn is_search(&self) -> bool {
        use TokenKind::{Asterisk, Close, Name, Regexp};
        // After these it says that they may be missing.
        self.is(self.at, "?")
            || (self.token(self.at).value == "?"
                && (self.at == 0
                    || !matches!(self.token(self.at - 1).kind, Name | Regexp | Close | Asterisk)))
    }

    fn part(&self) -> String {
        let (start, end) = (self.token(self.start).index, self.token(self.at).index);
        self.input[start..end].iter().collect()
    }

    fn rewind(&mut self, state: State) {
        (self.at, self.step, self.state) = (self.start, 0, state);
    }

    /// <https://urlpattern.spec.whatwg.org/#change-state>
    fn change(&mut self, next: State, skip: usize) {
        if let State::In(part) = self.state {
            self.init.parts[part] = Some(self.part());
        }
        // What comes before in an address is empty then, and does not match all.
        let order = |state| match state {
            State::In(part) => part,
            State::Authority => PROTOCOL,
            State::Init | State::Done => usize::MAX,
        };
        let (from, to) = (order(self.state), order(next));
        if from != usize::MAX && to != usize::MAX {
            let missing = |part: usize| from < part && part < to && (part != HOSTNAME || to >= PORT);
            for (part, value) in
                [(HOSTNAME, ""), (PATHNAME, if self.is_special { "/" } else { "" }), (SEARCH, "")]
            {
                if missing(part) && self.init.parts[part].is_none() {
                    self.init.parts[part] = Some(value.to_owned());
                }
            }
        }
        self.state = next;
        self.at += skip;
        (self.start, self.step) = (self.at, 0);
    }

    fn run(&mut self) -> Result<(), Invalid> {
        let mut depth = 0;
        while self.at < self.tokens.len() {
            self.step = 1;
            match self.token(self.at).kind {
                TokenKind::End => match self.state {
                    // There was no protocol, so this is relative.
                    State::Init => {
                        self.rewind(State::Init);
                        if self.is(self.at, "#") {
                            self.change(State::In(HASH), 1);
                        } else if self.is_search() {
                            self.change(State::In(SEARCH), 1);
                        } else {
                            self.change(State::In(PATHNAME), 0);
                        }
                    }
                    State::Authority => self.rewind(State::In(HOSTNAME)),
                    _ => {
                        self.change(State::Done, 0);
                        return Ok(());
                    }
                },
                TokenKind::Open => depth += 1,
                TokenKind::Close if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        self.look()?;
                    }
                }
                _ if depth > 0 => {}
                _ => self.look()?,
            }
            self.at += self.step;
        }
        Ok(())
    }

    fn look(&mut self) -> Result<(), Invalid> {
        let at = self.at;
        let after = if self.is(at, "/") {
            Some((PATHNAME, 0))
        } else if self.is_search() {
            Some((SEARCH, 1))
        } else if self.is(at, "#") {
            Some((HASH, 1))
        } else {
            None
        };
        match self.state {
            State::Init if self.is(at, ":") => self.rewind(State::In(PROTOCOL)),
            State::In(PROTOCOL) if self.is(at, ":") => {
                let component = Component::new(&self.part(), protocol, &Options::default())?;
                self.is_special = may_be_special(&component);
                if self.is(at + 1, "/") && self.is(at + 2, "/") {
                    self.change(State::Authority, 3);
                } else if self.is_special {
                    self.change(State::Authority, 1);
                } else {
                    self.change(State::In(PATHNAME), 1);
                }
            }
            State::Authority if self.is(at, "@") => self.rewind(State::In(USERNAME)),
            State::Authority if after.is_some() => self.rewind(State::In(HOSTNAME)),
            State::In(USERNAME) if self.is(at, ":") => self.change(State::In(PASSWORD), 1),
            State::In(USERNAME | PASSWORD) if self.is(at, "@") => self.change(State::In(HOSTNAME), 1),
            State::In(HOSTNAME) if self.is(at, "[") => self.brackets += 1,
            State::In(HOSTNAME) if self.is(at, "]") => self.brackets -= 1,
            State::In(HOSTNAME) if self.is(at, ":") && self.brackets == 0 => self.change(State::In(PORT), 1),
            State::In(own @ (HOSTNAME | PORT | PATHNAME | SEARCH)) => {
                if let Some((part, skip)) = after.filter(|(part, _)| *part > own) {
                    self.change(State::In(part), skip);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

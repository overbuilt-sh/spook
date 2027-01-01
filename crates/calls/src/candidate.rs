//! Addresses at which one side of a call may be reached: <https://www.rfc-editor.org/rfc/rfc8839#section-5.1>

use std::fmt;

/// How an address was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// It belongs to the computer itself.
    Host,
    /// A STUN server saw it.
    ServerReflexive,
    /// The other side saw it.
    PeerReflexive,
    /// A TURN server passes on what comes there.
    Relay,
}

impl Kind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::ServerReflexive => "srflx",
            Self::PeerReflexive => "prflx",
            Self::Relay => "relay",
        }
    }

    fn read(name: &str) -> Option<Self> {
        [Self::Host, Self::ServerReflexive, Self::PeerReflexive, Self::Relay]
            .into_iter()
            .find(|kind| kind.name().eq_ignore_ascii_case(name))
    }
}

/// One candidate. The address is text, as it may be a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub foundation: String,
    /// 1 for RTP and 2 for RTCP.
    pub component: u16,
    /// In lower case. Others than `udp` and `tcp` are kept, and never used.
    pub protocol: String,
    pub priority: u32,
    pub address: String,
    pub port: u16,
    pub kind: Kind,
    pub related: Option<(String, u16)>,
    pub tcp_kind: Option<String>,
    /// The name for ICE of the description that this belongs to.
    pub fragment: Option<String>,
}

impl Candidate {
    /// Reads `candidate:…`.
    pub fn read(text: &str) -> Option<Self> {
        let text = text.strip_prefix("candidate:").filter(|it| !it.starts_with([' ', '\t']))?;
        let mut words = text.split_ascii_whitespace();
        let foundation = words.next().filter(|it| it.len() <= 32 && it.bytes().all(is_ice_char))?;
        let component = words.next()?.parse().ok().filter(|it| (1..=256).contains(it))?;
        let protocol = words.next()?.to_ascii_lowercase();
        let priority = words.next()?.parse().ok().filter(|it| (1..1 << 31).contains(it))?;
        let address = words.next().filter(|it| is_address(it))?;
        let port = words.next()?.parse().ok()?;
        if words.next()? != "typ" {
            return None;
        }
        let kind = Kind::read(words.next()?)?;

        let (mut related_address, mut related_port) = (None, None);
        let (mut tcp_kind, mut fragment) = (None, None);
        let mut is_first = true;
        // Everything else is pairs of a name and a value, and unknown ones are fine.
        while let Some(name) = words.next() {
            let value = words.next()?;
            match name {
                "raddr" => related_address = Some(value).filter(|it| is_address(it)),
                "rport" => related_port = Some(value.parse().ok()?),
                "tcptype" if is_first => tcp_kind = Some(value.to_ascii_lowercase()),
                "ufrag" => fragment = Some(value.to_owned()),
                _ => {}
            }
            is_first &= matches!(name, "raddr" | "rport");
        }
        // Without this, nobody knows who has to begin.
        let is_known = tcp_kind.as_deref().is_some_and(|it| matches!(it, "active" | "passive" | "so"));
        if protocol == "tcp" && kind != Kind::Relay && !is_known {
            return None;
        }
        if related_address.is_some() != related_port.is_some()
            || (kind != Kind::Host && related_port.is_none())
        {
            return None;
        }
        Some(Self {
            foundation: foundation.to_owned(),
            component,
            protocol,
            priority,
            address: address.to_owned(),
            port,
            kind,
            related: related_address.map(str::to_owned).zip(related_port),
            tcp_kind,
            fragment,
        })
    }
}

impl fmt::Display for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { foundation, component, protocol, priority, address, port, kind, .. } = self;
        let kind = kind.name();
        write!(f, "candidate:{foundation} {component} {protocol} {priority} {address} {port} typ {kind}")?;
        if let Some((address, port)) = &self.related {
            write!(f, " raddr {address} rport {port}")?;
        }
        if let Some(kind) = &self.tcp_kind {
            write!(f, " tcptype {kind}")?;
        }
        if let Some(fragment) = &self.fragment {
            write!(f, " ufrag {fragment}")?;
        }
        Ok(())
    }
}

/// Whether names and passwords for ICE may have this character.
pub(crate) const fn is_ice_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/')
}

/// Whether this can be an address or the name of a computer.
fn is_address(text: &str) -> bool {
    text.len() <= 255
        && text.bytes().all(|it| it.is_ascii_alphanumeric() || matches!(it, b'.' | b':' | b'-' | b'_' | b'%'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_are_written_as_they_were_read() {
        for text in [
            "candidate:1 1 udp 2113929471 203.0.113.100 10100 typ host",
            "candidate:1905690388 1 udp 2113937151 5f0c2a1e-0000-4000-8000-000000000000.local 58041 typ host ufrag thC8",
            "candidate:842163049 1 udp 1677729535 203.0.113.7 46154 typ srflx raddr 0.0.0.0 rport 0",
            "candidate:3 1 tcp 1518280447 2001:db8::1 9 typ host tcptype active",
        ] {
            assert_eq!(Candidate::read(text).unwrap().to_string(), text);
        }
    }

    #[test]
    fn unknown_extras_do_no_harm() {
        let read = Candidate::read("candidate:0 1 UDP 1 192.0.2.1 9 typ HOST generation 0 network-cost 999")
            .unwrap();
        assert_eq!((read.protocol.as_str(), read.kind, read.port), ("udp", Kind::Host, 9));
    }

    #[test]
    fn what_is_no_candidate_is_refused() {
        for text in [
            "",
            "candidate:",
            "(Invalid) candidate",
            "candidate:1 1 udp 1 192.0.2.1 9",
            "candidate:1 1 udp 1 192.0.2.1 9 typ nobody",
            "candidate:1 1 udp 1 192.0.2.1 70000 typ host",
            "candidate:1 0 udp 1 192.0.2.1 9 typ host",
            "candidate:1 1 udp 1 192.0.2.1 9 typ host raddr",
            "candidate:1 1 udp 1 <b> 9 typ host",
            "a=candidate:1 1 udp 1 192.0.2.1 9 typ host",
            "candidate: 1 1 udp 1 192.0.2.1 9 typ host",
            "candidate:1 1 tcp 1 192.0.2.1 9 typ host",
            "candidate:1 1 tcp 1 192.0.2.1 9 typ host tcptype other",
            "candidate:1 1 tcp 1 192.0.2.1 9 typ host generation 0 tcptype active",
        ] {
            assert_eq!(Candidate::read(text), None, "{text}");
        }
    }
}

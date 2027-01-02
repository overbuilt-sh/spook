use super::{Description, Fingerprint, Media, Section};
use std::fmt::{self, Display, Formatter};

impl Display for Description {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "v=0\r\no=- {} {} IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n", self.id, self.version)?;
        for names in &self.bundles {
            write!(f, "a=group:BUNDLE")?;
            names.iter().try_for_each(|name| write!(f, " {name}"))?;
            write!(f, "\r\n")?;
        }
        if self.allows_mixed_extensions {
            write!(f, "a=extmap-allow-mixed\r\n")?;
        }
        if self.has_stream_semantics {
            write!(f, "a=msid-semantic:WMS *\r\n")?;
        }
        self.sections.iter().try_for_each(|section| section.fmt(f))
    }
}

impl Display for Section {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        // Real addresses are only in candidates, so that there is one place less to leak them.
        let port = if self.is_rejected || self.is_bundle_only { 0 } else { 9 };
        write!(f, "m={} {port} {}", self.media.name(), self.protocol)?;
        match self.media {
            Media::Data => write!(f, " webrtc-datachannel")?,
            _ if self.codecs.is_empty() => write!(f, " 0")?,
            _ => self.codecs.iter().try_for_each(|codec| write!(f, " {}", codec.payload))?,
        }
        write!(f, "\r\nc=IN IP4 0.0.0.0\r\n")?;
        if self.media != Media::Data {
            write!(f, "a=rtcp:9 IN IP4 0.0.0.0\r\n")?;
        }
        for candidate in &self.candidates {
            write!(f, "a={candidate}\r\n")?;
        }
        if self.has_all_candidates {
            write!(f, "a=end-of-candidates\r\n")?;
        }
        if let (Some(fragment), Some(password)) = (&self.fragment, &self.password) {
            write!(f, "a=ice-ufrag:{fragment}\r\na=ice-pwd:{password}\r\n")?;
        }
        if self.trickles {
            write!(f, "a=ice-options:trickle\r\n")?;
        }
        for Fingerprint { algorithm, bytes } in &self.fingerprints {
            write!(f, "a=fingerprint:{algorithm} ")?;
            for (index, byte) in bytes.iter().enumerate() {
                write!(f, "{}{byte:02X}", if index == 0 { "" } else { ":" })?;
            }
            write!(f, "\r\n")?;
        }
        if let Some(setup) = self.setup {
            write!(f, "a=setup:{}\r\n", setup.name())?;
        }
        if let Some(mid) = &self.mid {
            write!(f, "a=mid:{mid}\r\n")?;
        }
        if self.is_bundle_only {
            write!(f, "a=bundle-only\r\n")?;
        }
        if self.media == Media::Data {
            if let Some(port) = self.sctp_port {
                write!(f, "a=sctp-port:{port}\r\n")?;
            }
            if let Some(size) = self.max_message {
                write!(f, "a=max-message-size:{size}\r\n")?;
            }
            return Ok(());
        }
        self.write_rtp(f)
    }
}

impl Section {
    /// Writes what only sections for sound and pictures have.
    fn write_rtp(&self, f: &mut Formatter<'_>) -> fmt::Result {
        for extension in &self.extensions {
            write!(f, "a=extmap:{}", extension.id)?;
            if let Some(direction) = extension.direction {
                write!(f, "/{}", direction.name())?;
            }
            write!(f, " {}\r\n", extension.uri)?;
        }
        write!(f, "a={}\r\n", self.direction.name())?;
        for (stream, track) in &self.streams {
            write!(f, "a=msid:{stream}")?;
            if let Some(track) = track {
                write!(f, " {track}")?;
            }
            write!(f, "\r\n")?;
        }
        if self.shares_rtcp {
            write!(f, "a=rtcp-mux\r\n")?;
        }
        if self.has_short_rtcp {
            write!(f, "a=rtcp-rsize\r\n")?;
        }
        for codec in &self.codecs {
            write!(f, "a=rtpmap:{} {}/{}", codec.payload, codec.name, codec.clock)?;
            if codec.channels != 1 {
                write!(f, "/{}", codec.channels)?;
            }
            write!(f, "\r\n")?;
            for feedback in &codec.feedback {
                write!(f, "a=rtcp-fb:{} {feedback}\r\n", codec.payload)?;
            }
            if let Some(parameters) = &codec.parameters {
                write!(f, "a=fmtp:{} {parameters}\r\n", codec.payload)?;
            }
        }
        for layer in &self.layers {
            write!(f, "a=rid:{} {}\r\n", layer.id, if layer.is_sent { "send" } else { "recv" })?;
        }
        self.write_simulcast(f)?;
        for (kind, sources) in &self.source_groups {
            write!(f, "a=ssrc-group:{kind}")?;
            sources.iter().try_for_each(|source| write!(f, " {source}"))?;
            write!(f, "\r\n")?;
        }
        for (source, name) in &self.sources {
            match name {
                Some(name) => write!(f, "a=ssrc:{source} cname:{name}\r\n")?,
                None => write!(f, "a=ssrc:{source}\r\n")?,
            }
        }
        Ok(())
    }

    fn write_simulcast(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.layers.is_empty() {
            return Ok(());
        }
        write!(f, "a=simulcast:")?;
        let mut is_first = true;
        for (is_sent, name) in [(true, "send"), (false, "recv")] {
            let mut layers = self.layers.iter().filter(|it| it.is_sent == is_sent).peekable();
            if layers.peek().is_none() {
                continue;
            }
            write!(f, "{}{name} ", if is_first { "" } else { " " })?;
            is_first = false;
            for (index, layer) in layers.enumerate() {
                let (separator, mark) =
                    (if index == 0 { "" } else { ";" }, if layer.is_paused { "~" } else { "" });
                write!(f, "{separator}{mark}{}", layer.id)?;
            }
        }
        write!(f, "\r\n")
    }
}

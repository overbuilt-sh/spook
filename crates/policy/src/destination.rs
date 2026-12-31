//! <https://fetch.spec.whatwg.org/#concept-request-destination>

use serde::{Deserialize, Serialize};

/// What a response is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Destination {
    /// Of scripts that fetch, and others without a place of their own.
    #[default]
    Empty,
    Audio,
    AudioWorklet,
    CompressionDictionary,
    Document,
    Embed,
    Font,
    Frame,
    Iframe,
    Image,
    Json,
    Manifest,
    Object,
    Report,
    Script,
    ServiceWorker,
    SharedWorker,
    SpeculationRules,
    Style,
    Text,
    Track,
    Video,
    Worker,
}

impl Destination {
    pub const ALL: [Self; 23] = [
        Self::Empty,
        Self::Audio,
        Self::AudioWorklet,
        Self::CompressionDictionary,
        Self::Document,
        Self::Embed,
        Self::Font,
        Self::Frame,
        Self::Iframe,
        Self::Image,
        Self::Json,
        Self::Manifest,
        Self::Object,
        Self::Report,
        Self::Script,
        Self::ServiceWorker,
        Self::SharedWorker,
        Self::SpeculationRules,
        Self::Style,
        Self::Text,
        Self::Track,
        Self::Video,
        Self::Worker,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::Audio => "audio",
            Self::AudioWorklet => "audioworklet",
            Self::CompressionDictionary => "compression-dictionary",
            Self::Document => "document",
            Self::Embed => "embed",
            Self::Font => "font",
            Self::Frame => "frame",
            Self::Iframe => "iframe",
            Self::Image => "image",
            Self::Json => "json",
            Self::Manifest => "manifest",
            Self::Object => "object",
            Self::Report => "report",
            Self::Script => "script",
            Self::ServiceWorker => "serviceworker",
            Self::SharedWorker => "sharedworker",
            Self::SpeculationRules => "speculationrules",
            Self::Style => "style",
            Self::Text => "text",
            Self::Track => "track",
            Self::Video => "video",
            Self::Worker => "worker",
        }
    }

    /// <https://fetch.spec.whatwg.org/#request-destination-script-like>
    pub fn is_script(self) -> bool {
        matches!(self, Self::AudioWorklet | Self::Script) || self.is_worker()
    }

    pub fn is_worker(self) -> bool {
        matches!(self, Self::ServiceWorker | Self::SharedWorker | Self::Worker)
    }

    /// Whether a document is made from the response.
    pub fn is_navigation(self) -> bool {
        matches!(self, Self::Document) || self.is_inside()
    }

    /// Whether that document is inside of another one.
    pub fn is_inside(self) -> bool {
        matches!(self, Self::Embed | Self::Frame | Self::Iframe | Self::Object)
    }
}

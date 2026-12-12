//! Input and output formats.

use std::path::Path;

/// Supported input formats beyond JSON.
#[derive(Debug, Default, Clone, Copy, clap::ValueEnum)]
pub enum Format {
    /// Detects from filetype, else defaults to JSON.
    #[default]
    Auto,
    /// JSON format.
    Json,
    /// JSONL format.
    Jsonl,
    /// YAML format.
    Yaml,
    /// TOML format.
    Toml,
    /// CBOR format.
    Cbor,
    /// `MessagePack` format.
    Msgpack,
}

impl Format {
    /// Whether this format produces binary (non-text) output.
    #[must_use]
    pub const fn is_binary(self) -> bool {
        matches!(self, Self::Cbor | Self::Msgpack)
    }

    /// The format to read `path` as: `explicit` unless it is
    /// [`Format::Auto`], else the format its extension names, else JSON
    /// (also for standard input, whose format cannot be detected).
    #[must_use]
    pub fn detect(path: Option<&Path>, explicit: Self) -> Self {
        if !matches!(explicit, Self::Auto) {
            return explicit;
        }
        match path.and_then(Path::extension).and_then(|e| e.to_str()) {
            Some("ndjson" | "jsonl") => Self::Jsonl,
            Some("yaml" | "yml") => Self::Yaml,
            Some("msgpack" | "mp") => Self::Msgpack,
            Some("toml") => Self::Toml,
            Some("cbor") => Self::Cbor,
            _ => Self::Json,
        }
    }
}

impl std::fmt::Display for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => write!(f, "Auto"),
            Self::Json => write!(f, "JSON"),
            Self::Jsonl => write!(f, "JSONL"),
            Self::Yaml => write!(f, "YAML"),
            Self::Toml => write!(f, "TOML"),
            Self::Cbor => write!(f, "CBOR"),
            Self::Msgpack => write!(f, "MessagePack"),
        }
    }
}

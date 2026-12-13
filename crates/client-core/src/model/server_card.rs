//! Parser and canonical formatter for ZephyrVox ServerCard join URLs.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Supported join URL layout version.
pub const SERVER_CARD_VERSION: u8 = 1;

/// Plaintext transport URL scheme.
pub const SCHEME_PLAIN: &str = "zephyrvox";

/// TLS-required transport URL scheme.
pub const SCHEME_TLS: &str = "zephyrvoxs";

/// Parsed ServerCard connection descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCard {
    /// Whether TLS (`zephyrvoxs://`) is required.
    pub tls: bool,
    /// Unbracketed hostname or IP address.
    pub host: String,
    /// Control-plane HTTP/WS port (`1..=65535`).
    pub port: u16,
    /// Lowercase 64-character hex SPKI SHA-256 fingerprint (present iff `tls == true`).
    pub fingerprint: Option<String>,
    /// Optional registration invite code carried by the join URL.
    pub invite: Option<String>,
}

/// Errors produced when parsing or constructing a [`ServerCard`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ServerCardError {
    /// Scheme is neither `zephyrvox` nor `zephyrvoxs`.
    #[error("unsupported scheme; expected zephyrvox:// or zephyrvoxs://")]
    InvalidScheme,
    /// Missing or invalid host:port authority.
    #[error("invalid host or port")]
    InvalidAuthority,
    /// Missing or unsupported `v` layout version.
    #[error("unsupported server card version; expected v=1")]
    UnsupportedVersion,
    /// `zephyrvoxs://` card is missing a valid 64-char hex SPKI fingerprint.
    #[error("TLS server card requires a 64-character hex SPKI SHA-256 fingerprint")]
    InvalidFingerprint,
    /// `zephyrvox://` plaintext card unexpectedly included `fp`.
    #[error("plaintext server card must not include a fingerprint")]
    UnexpectedFingerprint,
    /// Malformed query string segment.
    #[error("malformed query parameter")]
    MalformedQuery,
}

impl ServerCard {
    /// Parses a `zephyrvox://` or `zephyrvoxs://` join URL.
    ///
    /// # Errors
    ///
    /// Returns [`ServerCardError`] if the scheme, authority, version, or fingerprint
    /// invariant is violated.
    pub fn parse(raw: &str) -> Result<Self, ServerCardError> {
        // Split scheme from the remainder of the URL.
        let trimmed = raw.trim();
        let (scheme, rest) = trimmed
            .split_once("://")
            .ok_or(ServerCardError::InvalidScheme)?;
        let tls = match scheme.to_ascii_lowercase().as_str() {
            SCHEME_PLAIN => false,
            SCHEME_TLS => true,
            _ => return Err(ServerCardError::InvalidScheme),
        };

        // Separate authority from query string and strip optional trailing slash.
        let (authority_part, query_part) = match rest.split_once('?') {
            Some((a, q)) => (a.trim_end_matches('/'), q),
            None => return Err(ServerCardError::UnsupportedVersion),
        };
        let (host, port) = parse_authority(authority_part)?;

        // Parse and validate query parameters.
        let mut version: Option<u8> = None;
        let mut fingerprint: Option<String> = None;
        let mut invite: Option<String> = None;

        for pair in query_part.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (key, val) = pair
                .split_once('=')
                .ok_or(ServerCardError::MalformedQuery)?;
            let decoded = percent_decode(val)?;
            match key {
                "v" => {
                    let parsed = decoded
                        .parse::<u8>()
                        .map_err(|_| ServerCardError::UnsupportedVersion)?;
                    version = Some(parsed);
                }
                "fp" => {
                    fingerprint = Some(decoded);
                }
                "invite" if !decoded.is_empty() => {
                    invite = Some(decoded);
                }
                _ => {}
            }
        }

        if version != Some(SERVER_CARD_VERSION) {
            return Err(ServerCardError::UnsupportedVersion);
        }

        // Enforce strict TLS/fingerprint coupling invariants.
        let normalized_fp = match (tls, fingerprint) {
            (true, Some(fp)) => {
                let normalized = normalize_fingerprint(&fp)?;
                Some(normalized)
            }
            (true, None) => return Err(ServerCardError::InvalidFingerprint),
            (false, Some(_)) => return Err(ServerCardError::UnexpectedFingerprint),
            (false, None) => None,
        };

        Ok(Self {
            tls,
            host,
            port,
            fingerprint: normalized_fp,
            invite,
        })
    }

    /// Formats the ServerCard into canonical URL order (`v`, `fp`, `invite`).
    pub fn to_canonical_url(&self) -> String {
        let scheme = if self.tls { SCHEME_TLS } else { SCHEME_PLAIN };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };

        let mut url = format!("{scheme}://{host}:{}?v={SERVER_CARD_VERSION}", self.port);
        if let Some(fp) = &self.fingerprint {
            url.push_str("&fp=");
            url.push_str(&fp.to_ascii_lowercase());
        }
        if let Some(invite) = &self.invite {
            url.push_str("&invite=");
            url.push_str(invite);
        }
        url
    }

    /// Returns a copy of this card with the given invite code attached.
    pub fn with_invite(&self, invite_code: impl Into<String>) -> Self {
        let mut cloned = self.clone();
        cloned.invite = Some(invite_code.into());
        cloned
    }

    /// Returns a copy of this card without any invite code.
    pub fn without_invite(&self) -> Self {
        let mut cloned = self.clone();
        cloned.invite = None;
        cloned
    }

    /// Returns a display summary of the SPKI fingerprint (`16...16` hex characters) for cards.
    pub fn short_fingerprint(&self) -> Option<String> {
        let fp = self.fingerprint.as_deref()?;
        if fp.len() > 36 {
            Some(format!("{}...{}", &fp[..16], &fp[fp.len() - 16..]))
        } else {
            Some(fp.to_string())
        }
    }
}

/// Validates and normalizes a 64-character hexadecimal SPKI SHA-256 fingerprint.
///
/// Accepts optional leading `sha256:` prefix as well as `:`, `-`, or whitespace separators
/// to match `zephyrvox_wire::Fingerprint::parse`.
pub fn normalize_fingerprint(raw: &str) -> Result<String, ServerCardError> {
    let trimmed = raw.trim();
    let without_prefix = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("sha256:") {
        &trimmed[7..]
    } else {
        trimmed
    };
    let cleaned: String = without_prefix
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != ':' && *ch != '-')
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    if cleaned.len() != 64 || !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ServerCardError::InvalidFingerprint);
    }
    Ok(cleaned)
}

/// Splits `host:port` or `[ipv6]:port` into unbracketed host and valid port.
fn parse_authority(authority: &str) -> Result<(String, u16), ServerCardError> {
    if authority.is_empty() || authority.contains('/') {
        return Err(ServerCardError::InvalidAuthority);
    }

    let (host, port_str) = if let Some(rest) = authority.strip_prefix('[') {
        let (ipv6, after) = rest
            .split_once("]:")
            .ok_or(ServerCardError::InvalidAuthority)?;
        (ipv6, after)
    } else {
        authority
            .rsplit_once(':')
            .ok_or(ServerCardError::InvalidAuthority)?
    };

    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return Err(ServerCardError::InvalidAuthority);
    }
    let port = port_str
        .parse::<u16>()
        .map_err(|_| ServerCardError::InvalidAuthority)?;
    if port == 0 {
        return Err(ServerCardError::InvalidAuthority);
    }
    Ok((host.to_string(), port))
}

/// Decodes basic `%XX` URL query escapes.
fn percent_decode(input: &str) -> Result<String, ServerCardError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;

    while idx < bytes.len() {
        match bytes[idx] {
            b'+' => {
                out.push(b' ');
                idx += 1;
            }
            b'%' if idx + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[idx + 1..idx + 3])
                    .map_err(|_| ServerCardError::MalformedQuery)?;
                let byte =
                    u8::from_str_radix(hex, 16).map_err(|_| ServerCardError::MalformedQuery)?;
                out.push(byte);
                idx += 3;
            }
            b'%' => return Err(ServerCardError::MalformedQuery),
            b => {
                out.push(b);
                idx += 1;
            }
        }
    }

    String::from_utf8(out).map_err(|_| ServerCardError::MalformedQuery)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_FP: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn parses_and_formats_tls_card_with_invite() {
        let url = format!("zephyrvoxs://voice.example.com:8745?v=1&fp={SAMPLE_FP}&invite=AB12CD34");
        let card = ServerCard::parse(&url).expect("parse tls card");

        assert!(card.tls);
        assert_eq!(card.host, "voice.example.com");
        assert_eq!(card.port, 8745);
        assert_eq!(card.fingerprint.as_deref(), Some(SAMPLE_FP));
        assert_eq!(card.invite.as_deref(), Some("AB12CD34"));
        assert_eq!(card.to_canonical_url(), url);
    }

    #[test]
    fn parses_ipv6_plaintext_card() {
        let url = "zephyrvox://[::1]:8745?v=1";
        let card = ServerCard::parse(url).expect("parse ipv6 plain card");

        assert!(!card.tls);
        assert_eq!(card.host, "::1");
        assert_eq!(card.port, 8745);
        assert!(card.fingerprint.is_none());
        assert_eq!(card.to_canonical_url(), url);
    }

    #[test]
    fn enforces_tls_fingerprint_coupling_and_version() {
        assert_eq!(
            ServerCard::parse("zephyrvoxs://localhost:8745?v=1"),
            Err(ServerCardError::InvalidFingerprint)
        );
        assert_eq!(
            ServerCard::parse(&format!("zephyrvox://localhost:8745?v=1&fp={SAMPLE_FP}")),
            Err(ServerCardError::UnexpectedFingerprint)
        );
        assert_eq!(
            ServerCard::parse(&format!("zephyrvoxs://localhost:8745?v=2&fp={SAMPLE_FP}")),
            Err(ServerCardError::UnsupportedVersion)
        );
    }
}

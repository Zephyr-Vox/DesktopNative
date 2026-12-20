//! Parser and canonical formatter for Protocol v2 ZephyrVox ServerCard join URLs.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Supported Protocol v2 join URL layout version.
pub const SERVER_CARD_VERSION: u8 = 2;

/// Plaintext transport URL scheme.
pub const SCHEME_PLAIN: &str = "zephyrvox";

/// TLS-required transport URL scheme.
pub const SCHEME_TLS: &str = "zephyrvoxs";

/// Default control-plane port when omitted from a plaintext `zephyrvox://` card.
pub const DEFAULT_PLAIN_PORT: u16 = 8745;

/// Default control-plane port when omitted from a TLS `zephyrvoxs://` card.
pub const DEFAULT_TLS_PORT: u16 = 443;

/// Parsed Protocol v2 ServerCard connection descriptor.
///
/// Supports three transport trust configurations:
/// - Plaintext: `zephyrvox://host[:port][/base_path]?v=2[&server=<id>][&invite=<code>]`
/// - WebPKI TLS: `zephyrvoxs://host[:port][/base_path]?v=2[&server=<id>][&invite=<code>]`
/// - SPKI-Pinned TLS: `zephyrvoxs://host[:port][/base_path]?v=2&fp=<64-hex>[&server=<id>][&invite=<code>]`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCard {
    /// Whether TLS (`zephyrvoxs://`) is required.
    pub tls: bool,
    /// Unbracketed hostname or IP address.
    pub host: String,
    /// Control-plane HTTP/WS port (`1..=65535`).
    pub port: u16,
    /// Optional normalized base path (empty or leading-slash without trailing slash).
    #[serde(default)]
    pub base_path: String,
    /// Optional lowercase 64-char hex SPKI SHA-256 fingerprint (`None` on `zephyrvoxs://` means WebPKI TLS).
    pub fingerprint: Option<String>,
    /// Optional target server identifier (`&server=<id>`).
    #[serde(default)]
    pub server_id: Option<String>,
    /// Optional registration invite code carried by the join URL.
    pub invite: Option<String>,
}

/// Errors produced when parsing or constructing a [`ServerCard`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ServerCardError {
    /// Scheme is neither `zephyrvox` nor `zephyrvoxs`.
    #[error("unsupported scheme; expected zephyrvox:// or zephyrvoxs://")]
    InvalidScheme,
    /// Missing or invalid host or port authority.
    #[error("invalid host or port")]
    InvalidAuthority,
    /// Malformed or unsafe base path segment.
    #[error("invalid server card base path")]
    InvalidBasePath,
    /// Missing or unsupported `v` layout version.
    #[error("unsupported server card version; expected v=2")]
    UnsupportedVersion,
    /// Provided SPKI fingerprint is not a valid 64-character hex SHA-256 digest.
    #[error("invalid 64-character hex SPKI SHA-256 fingerprint")]
    InvalidFingerprint,
    /// `zephyrvox://` plaintext card unexpectedly included `fp`.
    #[error("plaintext server card must not include a fingerprint")]
    UnexpectedFingerprint,
    /// Target `server` identifier does not match `^[a-z0-9_-]{1,64}$`.
    #[error("invalid server identifier")]
    InvalidServerId,
    /// Malformed or duplicate query string segment.
    #[error("malformed query parameter")]
    MalformedQuery,
}

impl ServerCard {
    /// Parses a Protocol v2 `zephyrvox://` or `zephyrvoxs://` join URL.
    ///
    /// # Errors
    ///
    /// Returns [`ServerCardError`] if the scheme, authority, base path, version,
    /// server identifier, or TLS/fingerprint invariant is violated.
    pub fn parse(raw: &str) -> Result<Self, ServerCardError> {
        let trimmed = raw.trim();
        let (scheme, rest) = trimmed
            .split_once("://")
            .ok_or(ServerCardError::InvalidScheme)?;
        let tls = match scheme.to_ascii_lowercase().as_str() {
            SCHEME_PLAIN => false,
            SCHEME_TLS => true,
            _ => return Err(ServerCardError::InvalidScheme),
        };

        if rest.contains('#') {
            return Err(ServerCardError::MalformedQuery);
        }

        let (before_query, query_part) = rest
            .split_once('?')
            .ok_or(ServerCardError::UnsupportedVersion)?;

        let (authority_part, raw_path) = match before_query.find('/') {
            Some(idx) => (&before_query[..idx], &before_query[idx..]),
            None => (before_query, ""),
        };

        let (host, port) = parse_authority(authority_part, tls)?;
        let base_path = normalize_base_path(raw_path)?;

        let mut version: Option<u8> = None;
        let mut fingerprint: Option<String> = None;
        let mut server_id: Option<String> = None;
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
                    if version.is_some() {
                        return Err(ServerCardError::MalformedQuery);
                    }
                    let parsed = decoded
                        .parse::<u8>()
                        .map_err(|_| ServerCardError::UnsupportedVersion)?;
                    version = Some(parsed);
                }
                "fp" => {
                    if fingerprint.is_some() {
                        return Err(ServerCardError::MalformedQuery);
                    }
                    fingerprint = Some(decoded);
                }
                "server" => {
                    if server_id.is_some() {
                        return Err(ServerCardError::MalformedQuery);
                    }
                    let trimmed_id = decoded.trim();
                    if !trimmed_id.is_empty() {
                        if !is_valid_server_id(trimmed_id) {
                            return Err(ServerCardError::InvalidServerId);
                        }
                        server_id = Some(trimmed_id.to_owned());
                    }
                }
                "invite" => {
                    if invite.is_some() {
                        return Err(ServerCardError::MalformedQuery);
                    }
                    let trimmed_invite = decoded.trim();
                    if !trimmed_invite.is_empty() {
                        invite = Some(trimmed_invite.to_owned());
                    }
                }
                _ => {}
            }
        }

        if version != Some(SERVER_CARD_VERSION) {
            return Err(ServerCardError::UnsupportedVersion);
        }

        let normalized_fp = match (tls, fingerprint) {
            (true, Some(fp)) => Some(normalize_fingerprint(&fp)?),
            (true, None) => None,
            (false, Some(_)) => return Err(ServerCardError::UnexpectedFingerprint),
            (false, None) => None,
        };

        Ok(Self {
            tls,
            host,
            port,
            base_path,
            fingerprint: normalized_fp,
            server_id,
            invite,
        })
    }

    /// Returns the default control-plane port for this card's transport scheme.
    pub const fn default_port(&self) -> u16 {
        if self.tls {
            DEFAULT_TLS_PORT
        } else {
            DEFAULT_PLAIN_PORT
        }
    }

    /// Reports whether this card uses standard WebPKI TLS (`zephyrvoxs://` without `fp`).
    pub const fn is_webpki_tls(&self) -> bool {
        self.tls && self.fingerprint.is_none()
    }

    /// Reports whether this card uses SPKI-pinned TLS (`zephyrvoxs://` with `fp`).
    pub const fn is_pinned_tls(&self) -> bool {
        self.tls && self.fingerprint.is_some()
    }

    /// Formats the ServerCard into canonical URL order (`v`, `fp`, `server`, `invite`).
    pub fn to_canonical_url(&self) -> String {
        let scheme = if self.tls { SCHEME_TLS } else { SCHEME_PLAIN };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };

        let mut url = if self.port == self.default_port() {
            format!(
                "{scheme}://{host}{}?v={SERVER_CARD_VERSION}",
                self.base_path
            )
        } else {
            format!(
                "{scheme}://{host}:{}{}?v={SERVER_CARD_VERSION}",
                self.port, self.base_path
            )
        };
        if let Some(fp) = &self.fingerprint {
            url.push_str("&fp=");
            url.push_str(&fp.to_ascii_lowercase());
        }
        if let Some(server_id) = &self.server_id {
            url.push_str("&server=");
            url.push_str(server_id);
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

/// Validates a Protocol v2 server identifier (`^[a-z0-9_-]{1,64}$`).
pub fn is_valid_server_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// Normalizes an optional ServerCard base path (`""` or leading `/` with no trailing `/`).
pub fn normalize_base_path(raw: &str) -> Result<String, ServerCardError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Ok(String::new());
    }
    let normalized = trimmed.trim_end_matches('/');
    if !normalized.starts_with('/')
        || normalized.contains("..")
        || normalized.contains('\\')
        || normalized.contains('?')
        || normalized.contains('#')
        || normalized.chars().any(char::is_whitespace)
    {
        return Err(ServerCardError::InvalidBasePath);
    }
    Ok(normalized.to_owned())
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

/// Splits `host[:port]` or `[ipv6][:port]` into unbracketed host and valid port (with scheme default).
fn parse_authority(authority: &str, tls: bool) -> Result<(String, u16), ServerCardError> {
    if authority.is_empty() || authority.contains('/') || authority.contains('@') {
        return Err(ServerCardError::InvalidAuthority);
    }

    let default_port = if tls {
        DEFAULT_TLS_PORT
    } else {
        DEFAULT_PLAIN_PORT
    };

    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (ipv6, after) = rest
            .split_once(']')
            .ok_or(ServerCardError::InvalidAuthority)?;
        let port = if after.is_empty() {
            default_port
        } else if let Some(port_str) = after.strip_prefix(':') {
            parse_port(port_str)?
        } else {
            return Err(ServerCardError::InvalidAuthority);
        };
        (ipv6, port)
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        if h.contains(':') {
            return Err(ServerCardError::InvalidAuthority);
        }
        (h, parse_port(port_str)?)
    } else {
        (authority, default_port)
    };

    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return Err(ServerCardError::InvalidAuthority);
    }
    Ok((host.to_ascii_lowercase(), port))
}

fn parse_port(raw: &str) -> Result<u16, ServerCardError> {
    let port = raw
        .parse::<u16>()
        .map_err(|_| ServerCardError::InvalidAuthority)?;
    if port == 0 {
        return Err(ServerCardError::InvalidAuthority);
    }
    Ok(port)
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
    fn parses_and_formats_pinned_tls_card_with_server_and_invite() {
        let url = format!(
            "zephyrvoxs://voice.example.com:8745/chat?v=2&fp={SAMPLE_FP}&server=team_alpha&invite=AB12CD34"
        );
        let card = ServerCard::parse(&url).expect("parse tls card");

        assert!(card.tls);
        assert!(card.is_pinned_tls());
        assert!(!card.is_webpki_tls());
        assert_eq!(card.host, "voice.example.com");
        assert_eq!(card.port, 8745);
        assert_eq!(card.base_path, "/chat");
        assert_eq!(card.fingerprint.as_deref(), Some(SAMPLE_FP));
        assert_eq!(card.server_id.as_deref(), Some("team_alpha"));
        assert_eq!(card.invite.as_deref(), Some("AB12CD34"));
        assert_eq!(card.to_canonical_url(), url);
    }

    #[test]
    fn parses_webpki_tls_card_with_default_port() {
        let url = "zephyrvoxs://voice.example.com?v=2";
        let card = ServerCard::parse(url).expect("parse webpki card");

        assert!(card.tls);
        assert!(card.is_webpki_tls());
        assert_eq!(card.host, "voice.example.com");
        assert_eq!(card.port, DEFAULT_TLS_PORT);
        assert!(card.base_path.is_empty());
        assert!(card.fingerprint.is_none());
        assert_eq!(card.to_canonical_url(), url);
    }

    #[test]
    fn parses_ipv6_plaintext_card_with_default_port() {
        let url = "zephyrvox://[::1]?v=2";
        let card = ServerCard::parse(url).expect("parse ipv6 plain card");

        assert!(!card.tls);
        assert_eq!(card.host, "::1");
        assert_eq!(card.port, DEFAULT_PLAIN_PORT);
        assert!(card.fingerprint.is_none());
        assert_eq!(card.to_canonical_url(), url);
    }

    #[test]
    fn enforces_protocol_v2_and_plaintext_fingerprint_invariants() {
        assert_eq!(
            ServerCard::parse(&format!("zephyrvox://localhost:8745?v=2&fp={SAMPLE_FP}")),
            Err(ServerCardError::UnexpectedFingerprint)
        );
        assert_eq!(
            ServerCard::parse(&format!("zephyrvoxs://localhost:8745?v=1&fp={SAMPLE_FP}")),
            Err(ServerCardError::UnsupportedVersion)
        );
        assert_eq!(
            ServerCard::parse("zephyrvoxs://localhost:8745?v=2&server=Bad Space"),
            Err(ServerCardError::InvalidServerId)
        );
        assert_eq!(
            ServerCard::parse("zephyrvoxs://localhost/a/../b?v=2"),
            Err(ServerCardError::InvalidBasePath)
        );
    }
}

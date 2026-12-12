//! 63-bit Snowflake identifier type shared across all domain entities.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;
use std::str::FromStr;

/// Positive 63-bit Snowflake identifier assigned by `CommunityServer`.
///
/// Server endpoints serialize Snowflake IDs as JSON numbers in auth/RBAC routes
/// and as decimal JSON strings in channel/moderation/realtime routes. This type
/// deserializes both forms without precision loss.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SnowflakeId(pub i64);

impl SnowflakeId {
    /// Creates a new [`SnowflakeId`] from a positive 63-bit integer.
    pub const fn new(raw: i64) -> Self {
        Self(raw)
    }

    /// Returns the underlying 64-bit signed integer value.
    pub const fn raw(self) -> i64 {
        self.0
    }
}

impl fmt::Display for SnowflakeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for SnowflakeId {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.trim().parse::<i64>().map(Self)
    }
}

impl From<i64> for SnowflakeId {
    fn from(value: i64) -> Self {
        Self(value)
    }
}

impl Serialize for SnowflakeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for SnowflakeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SnowflakeVisitor;

        impl<'de> de::Visitor<'de> for SnowflakeVisitor {
            type Value = SnowflakeId;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a positive 63-bit integer or decimal string")
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                if value <= 0 {
                    return Err(E::custom("snowflake id must be positive"));
                }
                Ok(SnowflakeId(value))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                let signed = i64::try_from(value)
                    .map_err(|_| E::custom("snowflake id exceeds 63-bit range"))?;
                self.visit_i64(signed)
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                let parsed = value
                    .parse::<i64>()
                    .map_err(|_| E::custom("invalid decimal snowflake id"))?;
                self.visit_i64(parsed)
            }
        }

        deserializer.deserialize_any(SnowflakeVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_both_json_number_and_string_above_js_safe_integer() {
        let large_id = (1_i64 << 56) + 123_456_789;
        let from_number: SnowflakeId =
            serde_json::from_str(&large_id.to_string()).expect("parse number");
        let from_string: SnowflakeId =
            serde_json::from_str(&format!("\"{large_id}\"")).expect("parse string");

        assert_eq!(from_number.raw(), large_id);
        assert_eq!(from_string.raw(), large_id);
    }

    #[test]
    fn rejects_non_positive_snowflake_ids() {
        assert!(serde_json::from_str::<SnowflakeId>("0").is_err());
        assert!(serde_json::from_str::<SnowflakeId>("-42").is_err());
        assert!(serde_json::from_str::<SnowflakeId>("\"0\"").is_err());
    }
}

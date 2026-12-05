//! Caller identity. The access key exists only inside a request's [`Caller`]; what gets stored is
//! its HMAC fingerprint.

use crate::Helios;
use crate::config::Secret;
use crate::error::{Error, Result};

/// The caller of a `/v1` request. `Debug` never shows the key.
#[derive(Debug, Clone)]
pub struct Caller {
    pub access_key: Secret,
    pub user_fp: String,
}

/// `x-access-key` wins; otherwise `Authorization: Bearer <key>`.
pub fn access_key<'a>(x_access_key: Option<&'a str>, authorization: Option<&'a str>) -> Option<&'a str> {
    let bearer = || {
        let (scheme, token) = authorization?.split_once(' ')?;
        scheme.eq_ignore_ascii_case("bearer").then_some(token)
    };
    x_access_key.filter(|k| !k.trim().is_empty()).or_else(bearer).map(str::trim).filter(|k| !k.is_empty())
}

impl Helios {
    pub fn caller(&self, x_access_key: Option<&str>, authorization: Option<&str>) -> Result<Caller> {
        let key = access_key(x_access_key, authorization).ok_or_else(|| {
            Error::InvalidAccessKey("no access key: send x-access-key or Authorization: Bearer".into())
        })?;
        // gRPC metadata only carries visible ASCII.
        if !key.bytes().all(|b| (0x21..0x7f).contains(&b)) || key.len() > 1024 {
            return Err(Error::InvalidAccessKey("the access key contains invalid characters".into()));
        }
        Ok(Caller { access_key: Secret::new(key), user_fp: self.secrets.fingerprint(key) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_precedence() {
        assert_eq!(access_key(Some("a"), Some("Bearer b")), Some("a"));
        assert_eq!(access_key(None, Some("bearer b")), Some("b"));
        assert_eq!(access_key(Some("  "), Some("Bearer b")), Some("b"));
        assert_eq!(access_key(None, Some("Basic b")), None);
        assert_eq!(access_key(None, Some("Bearer ")), None);
        assert_eq!(access_key(None, None), None);
    }

    #[test]
    fn debug_of_a_caller_has_no_key() {
        let caller = Caller { access_key: Secret::new("very-secret-key"), user_fp: "ab".into() };
        assert!(!format!("{caller:?}").contains("very-secret-key"));
    }
}

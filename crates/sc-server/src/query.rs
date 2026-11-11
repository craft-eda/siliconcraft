//! The query string of a request: strict, percent-decoded, UTF-8 checked.

use crate::api::ApiError;

/// Most parameters in one query.
pub(crate) const MAX_PARAMS: usize = 8;

/// The decoded parameters, in request order.
#[derive(Debug, Default)]
pub(crate) struct Query(Vec<(String, String)>);

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes `s` (`+` is a space). Invalid escapes and invalid UTF-8 are errors.
pub(crate) fn decode(text: &str) -> Result<String, ApiError> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' => {
                let (Some(high), Some(low)) = (
                    bytes.get(at + 1).copied().and_then(hex),
                    bytes.get(at + 2).copied().and_then(hex),
                ) else {
                    return Err(ApiError::bad("a percent escape is not two hex digits"));
                };
                out.push(high << 4 | low);
                at += 3;
            }
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            other => {
                out.push(other);
                at += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| ApiError::bad("the text is not valid UTF-8"))
}

impl Query {
    /// Parses `a=b&c=d`. A parameter without `=` has an empty value.
    pub(crate) fn parse(raw: Option<&str>) -> Result<Query, ApiError> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        for part in raw.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
            if pairs.len() == MAX_PARAMS {
                return Err(ApiError::bad("too many parameters"));
            }
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            let k = decode(k)?;
            if pairs.iter().any(|(have, _)| *have == k) {
                return Err(ApiError::bad(&format!("parameter `{k}` is given twice")));
            }
            pairs.push((k, decode(v)?));
        }
        Ok(Query(pairs))
    }

    /// Fails for any parameter that is not in `known`.
    pub(crate) fn only(&self, known: &[&str]) -> Result<(), ApiError> {
        for (k, _) in &self.0 {
            if !known.contains(&k.as_str()) {
                return Err(ApiError::bad(&format!("unknown parameter `{k}`")));
            }
        }
        Ok(())
    }

    pub(crate) fn pairs(&self) -> impl Iterator<Item = &(String, String)> {
        self.0.iter()
    }

    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// A number parameter, or `default` when it is absent.
    pub(crate) fn number<T: std::str::FromStr>(
        &self,
        key: &str,
        default: T,
    ) -> Result<T, ApiError> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => v
                .parse()
                .map_err(|_| ApiError::bad(&format!("`{key}` is not a number in range"))),
        }
    }
}

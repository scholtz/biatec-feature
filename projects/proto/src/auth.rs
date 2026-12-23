//! Bearer keys in gRPC metadata.

use tonic::metadata::MetadataMap;

/// Reads `authorization: Bearer <key>` or `x-api-key: <key>`.
pub fn bearer(metadata: &MetadataMap) -> Option<&str> {
    let header = |name| metadata.get(name).and_then(|v| v.to_str().ok());
    header("authorization")
        .map(strip_scheme)
        .or_else(|| header("x-api-key"))
        .filter(|key| !key.is_empty())
}

/// Removes an optional `Bearer` scheme.
pub fn strip_scheme(value: &str) -> &str {
    match value.split_once(' ') {
        Some((scheme, key)) if scheme.eq_ignore_ascii_case("bearer") => key.trim(),
        _ => value.trim(),
    }
}

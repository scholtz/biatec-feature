//! Generated gRPC contracts.

pub mod auth;
pub mod backoff;
pub mod clock;
pub mod fields;
pub mod watch;

use sha2::{Digest, Sha256};

/// Larger metric values, in either direction, are refused: a single one would hide
/// all others in the results of an experiment.
pub const MAX_METRIC_VALUE: f64 = 1e15;

/// Highest `Snapshot.schema_version` this build reads and writes.
pub const SCHEMA_VERSION: u32 = 1;
/// Upper bound for one encoded gRPC message.
pub const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

pub mod sync {
    tonic::include_proto!("biatec.sync.v1");
}

#[allow(deprecated)]
pub mod flagd {
    pub mod sync {
        tonic::include_proto!("flagd.sync.v1");
    }
    pub mod evaluation_v1 {
        tonic::include_proto!("flagd.evaluation.v1");
    }
    pub mod evaluation_v2 {
        tonic::include_proto!("flagd.evaluation.v2");
    }
}

/// One-way name of a person in the data of experiments, so that names stay in the
/// environment of the application. A warehouse computes the same for its own tables.
pub fn unit(project: &str, targeting_key: &str) -> String {
    let hash = sha256(format!("{project}\0{targeting_key}"));
    hash[..16].iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(data: impl AsRef<[u8]>) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

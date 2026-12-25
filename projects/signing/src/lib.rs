//! Signatures of flag data with Falcon-1024 in the deterministic variant that
//! Algorand uses. Falcon also resists attacks with quantum computers.
//!
//! The control plane signs every snapshot. Whoever has the public key can check
//! that the flags come from it, no matter which edges, disks and networks they
//! passed. The same data always gets the same signature, so replicas of the
//! control plane need no coordination.

use std::fmt;
use std::str::FromStr;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

/// Names the algorithm wherever a public key is written down.
const PREFIX: &str = "falcon1024:";
/// Separates these signatures from all others that a key could make.
const DOMAIN: &[u8] = b"biatec-feature/snapshot/v1\0";

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the signing key must be 32 random bytes in Base64 (openssl rand -base64 32)")]
    Seed,
    #[error("a public key starts with '{PREFIX}' and has 1793 bytes in Base64")]
    PublicKey,
    #[error("Falcon: {0}")]
    Falcon(String),
    #[error("not signed")]
    Missing,
    #[error("signed with the key '{0}', which is not trusted here")]
    Untrusted(String),
    #[error("the signature is wrong")]
    Wrong,
}

/// What a signature covers. A receiver takes `project`, `environment` and
/// `revision` from the message that it checks, and calculates the hashes.
#[derive(Clone, Copy, Debug)]
pub struct Statement<'a> {
    pub project: &'a str,
    pub environment: &'a str,
    pub revision: u64,
    pub schema_version: u32,
    /// SHA-256 of the whole content.
    pub content: &'a [u8],
    /// SHA-256 of the flag definition alone, for receivers that get only this part.
    pub definition: &'a [u8],
}

impl Statement<'_> {
    fn encode(&self) -> Vec<u8> {
        let mut out = DOMAIN.to_vec();
        // With their lengths, so that two different statements never look the same.
        for field in [
            self.project.as_bytes(),
            self.environment.as_bytes(),
            &self.revision.to_be_bytes(),
            &self.schema_version.to_be_bytes(),
            self.content,
            self.definition,
        ] {
            out.extend((field.len() as u64).to_be_bytes());
            out.extend(field);
        }
        out
    }
}

pub struct Signer {
    private: Vec<u8>,
    public: PublicKey,
}

impl Signer {
    pub fn sign(&self, statement: &Statement<'_>) -> Result<Vec<u8>, Error> {
        algo_falcon::falcon_sign(&self.private, &statement.encode()).map_err(falcon)
    }

    pub fn public_key(&self) -> &PublicKey {
        &self.public
    }
}

/// The text is the seed of the key: 32 random bytes in Base64.
impl FromStr for Signer {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let seed = STANDARD.decode(text.trim()).map_err(|_| Error::Seed)?;
        if seed.len() != algo_falcon::FALCON_SEED_SIZE {
            return Err(Error::Seed);
        }
        let (public, private) = algo_falcon::falcon_keygen(&seed).map_err(falcon)?;
        Ok(Self { private, public: PublicKey::new(public)? })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey {
    id: String,
    bytes: Vec<u8>,
}

impl PublicKey {
    fn new(bytes: Vec<u8>) -> Result<Self, Error> {
        if bytes.len() != algo_falcon::FALCON_DET1024_PUBKEY_SIZE {
            return Err(Error::PublicKey);
        }
        let id = Sha256::digest(&bytes)[..8].iter().map(|b| format!("{b:02x}")).collect();
        Ok(Self { id, bytes })
    }

    /// Short name of the key. It says which key to use and proves nothing.
    pub fn id(&self) -> &str {
        &self.id
    }
}

impl FromStr for PublicKey {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let encoded = text.trim().strip_prefix(PREFIX).ok_or(Error::PublicKey)?;
        Self::new(STANDARD.decode(encoded).map_err(|_| Error::PublicKey)?)
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PREFIX}{}", STANDARD.encode(&self.bytes))
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.id)
    }
}

/// The keys that a receiver trusts. During a change of the key these are two.
#[derive(Clone, Debug, Default)]
pub struct TrustedKeys(Vec<PublicKey>);

impl TrustedKeys {
    /// Without any key, nothing can be checked.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn verify(
        &self,
        statement: &Statement<'_>,
        key_id: &str,
        signature: &[u8],
    ) -> Result<(), Error> {
        if signature.is_empty() {
            return Err(Error::Missing);
        }
        let key = self.0.iter().find(|k| k.id == key_id);
        let key = key.ok_or_else(|| Error::Untrusted(key_id.chars().take(32).collect()))?;
        match algo_falcon::falcon_verify(&key.bytes, signature, &statement.encode()) {
            Ok(true) => Ok(()),
            _ => Err(Error::Wrong),
        }
    }
}

/// Public keys, separated by commas or white space.
impl FromStr for TrustedKeys {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let keys = text.split(|c: char| c == ',' || c.is_whitespace()).filter(|k| !k.is_empty());
        let keys = keys.map(str::parse).collect::<Result<Vec<_>, _>>()?;
        // Separators alone are a mistake, and must not turn the check off.
        if keys.is_empty() && !text.trim().is_empty() {
            return Err(Error::PublicKey);
        }
        Ok(Self(keys))
    }
}

fn falcon(error: algo_falcon::FalconError) -> Error {
    Error::Falcon(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    fn statement() -> Statement<'static> {
        Statement {
            project: "shop",
            environment: "production",
            revision: 7,
            schema_version: 1,
            content: &[1; 32],
            definition: &[2; 32],
        }
    }

    #[test]
    fn only_the_signed_statement_is_accepted() {
        let signer: Signer = SEED.parse().unwrap();
        let trusted: TrustedKeys = signer.public_key().to_string().parse().unwrap();
        let id = signer.public_key().id();
        let signature = signer.sign(&statement()).unwrap();
        assert_eq!(signature, signer.sign(&statement()).unwrap(), "deterministic");
        trusted.verify(&statement(), id, &signature).unwrap();
        for changed in [
            Statement { project: "shopp", ..statement() },
            Statement { environment: "staging", ..statement() },
            Statement { revision: 8, ..statement() },
            Statement { schema_version: 2, ..statement() },
            Statement { content: &[3; 32], ..statement() },
            Statement { definition: &[3; 32], ..statement() },
            // The same bytes, divided in another way.
            Statement { project: "shopp", environment: "roduction", ..statement() },
        ] {
            assert_eq!(trusted.verify(&changed, id, &signature), Err(Error::Wrong), "{changed:?}");
        }
        let mut spoiled = signature.clone();
        spoiled[100] ^= 1;
        for bad in [&spoiled[..], &signature[..40], &[0; 5000]] {
            assert_eq!(trusted.verify(&statement(), id, bad), Err(Error::Wrong));
        }
        assert_eq!(trusted.verify(&statement(), id, &[]), Err(Error::Missing));
    }

    #[test]
    fn a_second_key_makes_a_change_possible() {
        let old: Signer = SEED.parse().unwrap();
        let new: Signer = STANDARD.encode([9; 32]).parse().unwrap();
        let signature = new.sign(&statement()).unwrap();
        let id = new.public_key().id();
        let only_old: TrustedKeys = old.public_key().to_string().parse().unwrap();
        let unknown = only_old.verify(&statement(), id, &signature);
        assert_eq!(unknown, Err(Error::Untrusted(id.into())));
        // A signature cannot name another key.
        let lie = only_old.verify(&statement(), old.public_key().id(), &signature);
        assert_eq!(lie, Err(Error::Wrong));
        let both: TrustedKeys =
            format!("{}, \n{}", old.public_key(), new.public_key()).parse().unwrap();
        both.verify(&statement(), id, &signature).unwrap();
    }

    #[test]
    fn broken_keys_are_refused() {
        for seed in ["", "short", "AAAA", &STANDARD.encode([1; 33])] {
            assert_eq!(seed.parse::<Signer>().err(), Some(Error::Seed), "{seed}");
        }
        for key in ["falcon1024:AAAA", "falcon1024:?", "ed25519:AAAA", ",", " , "] {
            assert_eq!(key.parse::<TrustedKeys>().err(), Some(Error::PublicKey), "{key}");
        }
        assert!("".parse::<TrustedKeys>().unwrap().is_empty());
    }
}

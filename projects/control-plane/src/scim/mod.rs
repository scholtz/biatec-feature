//! System for Cross-domain Identity Management (RFC 7643 and RFC 7644): the documents that
//! identity providers send, without the network and the storage.
//!
//! Providers differ in how they read the standard, so names are compared without case, `"False"`
//! is `false`, and an attribute that this product does not have is ignored.

pub mod filter;
pub mod patch;
pub mod schema;

/// What is wrong with a request, as in section 3.12 of RFC 7644.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    InvalidFilter,
    InvalidPath,
    InvalidSyntax,
    InvalidValue,
    Mutability,
    NoTarget,
    Uniqueness,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::InvalidFilter => "invalidFilter",
            Self::InvalidPath => "invalidPath",
            Self::InvalidSyntax => "invalidSyntax",
            Self::InvalidValue => "invalidValue",
            Self::Mutability => "mutability",
            Self::NoTarget => "noTarget",
            Self::Uniqueness => "uniqueness",
        }
    }
}

/// The text is for the log of the identity provider, in English as the standard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub kind: Kind,
    pub detail: String,
}

impl Problem {
    pub fn new(kind: Kind, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into() }
    }
}

pub type Result<T, E = Problem> = std::result::Result<T, E>;

use async_trait::async_trait;
use uuid::Uuid;

use super::Result;

/// Accounts and their sessions.
#[async_trait]
pub trait People: Send {
    async fn count_local_users(&mut self) -> Result<i64>;
    /// A local one, who signs in with a password.
    async fn insert_user(&mut self, user: &NewUser<'_>) -> Result<()>;
    /// `None` leaves a value as it is.
    async fn update_user(
        &mut self,
        id: Uuid,
        disabled: Option<bool>,
        password_hash: Option<&str>,
    ) -> Result<()>;
    /// `Error::NotFound` when it does not exist.
    async fn person(&mut self, id: Uuid) -> Result<Person>;

    /// In the organization where the person has worked last. False when the account is disabled
    /// or has another password or external id by now: whoever changes that ends only the
    /// sessions that exist.
    async fn start_session(&mut self, session: &NewSession<'_>) -> Result<bool>;
    async fn end_sessions_of(&mut self, person: Uuid) -> Result<()>;
}

pub struct NewUser<'a> {
    pub id: Uuid,
    pub username: &'a str,
    pub display_name: &'a str,
    pub password_hash: &'a str,
}

pub struct NewSession<'a> {
    pub hash: &'a [u8],
    pub person: Uuid,
    /// The one that was compared with the password of this sign-in, if any was.
    pub password_hash: Option<&'a str>,
    /// The one that a provider confirmed, if any did.
    pub external_id: Option<&'a str>,
    pub hours: i32,
}

#[derive(Debug, Clone)]
pub struct Person {
    pub username: String,
    pub provider: String,
}

//! Sign-in with the password of a company directory, whatever kind it is.

use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout, timeout_at};

use super::{Guess, Identity, SignedIn, register};
use crate::error::{Error, Result};

/// For all answers of the directory to one sign-in. What is stored here is not part of it.
const PATIENCE: Duration = Duration::from_secs(15);

/// Knows the people of a company, their passwords and their groups.
#[async_trait]
pub trait Directory: Send + Sync {
    async fn connect(&self) -> Result<Box<dyn Connection>>;
}

/// For one sign-in. The caller limits the time, and gives up a call that takes too long. Only
/// `close` follows then. Every error means that the directory did not decide.
#[async_trait]
pub trait Connection: Send {
    /// Nothing if several entries match, because that leaves open who is signing in.
    async fn find(&mut self, username: &str) -> Result<Option<Entry>>;

    /// Whether the directory lets this person in. It may count wrong passwords too.
    async fn accepts(&mut self, entry: &Entry, password: &str) -> Result<bool>;

    async fn groups(&mut self, entry: &Entry) -> Result<Vec<String>>;

    async fn close(&mut self);
}

/// A person in a directory.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Where the directory has the entry.
    pub id: String,
    /// Values that tell this entry from all others, the best first: `entryUUID`,
    /// `objectGUID` and the like stay when the person is renamed or moved, the last resort
    /// only as long as the name does. Without any, accounts follow the name.
    pub unique: Vec<String>,
    /// The short name for sign-ins.
    pub name: Option<String>,
    pub display_name: Option<String>,
}

/// How many sign-ins may ask the directory at the same moment. A directory is shared with
/// the whole company, and everybody who knows a name can start one.
pub(super) const SIMULTANEOUS: usize = 8;

/// A password that the directory does not answer in time counts as nothing, also when the
/// caller leaves before the answer. The directory may count it as wrong, but counting it here
/// would lock people out during an outage, and the limits of the directory itself still apply.
pub(super) async fn login(
    directory: &dyn Directory,
    gate: &Semaphore,
    guess: &Guess<'_>,
) -> Result<SignedIn> {
    let end = Instant::now() + PATIENCE;
    let busy = || Error::Unavailable("too many sign-ins at once".into());
    let turn = answer(end, async { gate.acquire().await.map_err(|_| busy()) })
        .await
        .map_err(|_| busy())?;
    let mut connection = answer(end, directory.connect()).await?;
    let result = check(&mut *connection, end, guess).await;
    // Others may ask the directory while this one stores what it learned.
    drop(turn);
    // Only polite. It would wait for a directory that no longer reads.
    let _ = timeout(Duration::from_secs(1), connection.close()).await;
    let (account, identity) = result?;
    match register(guess.accounts, identity).await {
        // Disabled here. The password may still be right elsewhere.
        Err(Error::InvalidCredentials) => {
            guess.settle(&account, false).await?;
            Err(Error::InvalidCredentials)
        }
        result => result,
    }
}

async fn answer<T>(end: Instant, work: impl Future<Output = Result<T>>) -> Result<T> {
    let late = |_| Error::Unavailable("the directory does not answer".into());
    timeout_at(end, work).await.map_err(late)?
}

/// Also returns the name under which failures of the account count.
async fn check(
    directory: &mut dyn Connection,
    end: Instant,
    guess: &Guess<'_>,
) -> Result<(String, Identity)> {
    let Some(entry) = answer(end, directory.find(guess.username)).await? else {
        guess.settle(guess.username, false).await?;
        return Err(Error::InvalidCredentials);
    };
    let name = entry.name.as_ref().map(|name| name.to_lowercase());
    let account = name.clone().unwrap_or_else(|| entry.id.to_lowercase());
    let username = name.unwrap_or_else(|| guess.username.to_owned());

    // The directory may lock the account too, for everything else.
    guess.allow(&account).await?;
    let right = answer(end, directory.accepts(&entry, guess.password)).await?;
    guess.settle(&account, right).await?;

    // Such a name would be taken for the id of another account.
    if username.to_lowercase().starts_with("guid:") {
        return Err(Error::InvalidCredentials);
    }
    // The account moves to the best id from what it followed before: a lesser one, as a
    // directory can gain attributes or let more of them be read, or the name.
    let mut ids = entry.unique.iter().map(|unique| format!("guid:{}", unique.to_lowercase()));
    let best = ids.next();
    let former_ids = best.iter().flat_map(|_| ids.clone().chain([username.clone()])).collect();
    let external_id = best.unwrap_or_else(|| username.clone());
    let identity = Identity {
        former_ids,
        provider: "ldap",
        external_id,
        display_name: entry.display_name.clone().unwrap_or_else(|| username.clone()),
        username,
        groups: answer(end, directory.groups(&entry)).await?,
    };
    Ok((account, identity))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::future::pending;
    use std::sync::{Arc, Mutex};

    use futures::future::join_all;
    use tokio::sync::Barrier;
    use uuid::Uuid;

    use super::*;
    use crate::db::{self, Accounts, GrantRecord, NewIdentity, SessionHolder, TokenHolder};

    #[derive(Clone, Copy, PartialEq)]
    enum Step {
        Connect,
        Find,
        Accept,
        Groups,
        Close,
    }

    /// Knows Alice by two names, and somebody without a short name.
    #[derive(Clone, Default)]
    struct Fake {
        /// Never answers this.
        silent: Option<Step>,
        /// Answers this with an error.
        broken: Option<Step>,
        /// So many passwords arrive before the first answer. The right one is answered last.
        together: Option<Arc<Barrier>>,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl Fake {
        async fn step(&self, step: Step) -> Result<()> {
            if self.silent == Some(step) {
                pending::<()>().await;
            }
            match self.broken == Some(step) {
                true => Err(Error::Unavailable("broken".into())),
                false => Ok(()),
            }
        }
    }

    #[async_trait]
    impl Directory for Fake {
        async fn connect(&self) -> Result<Box<dyn Connection>> {
            self.step(Step::Connect).await?;
            Ok(Box::new(self.clone()))
        }
    }

    #[async_trait]
    impl Connection for Fake {
        async fn find(&mut self, username: &str) -> Result<Option<Entry>> {
            self.step(Step::Find).await?;
            Ok(match username {
                "alice" | "alice@biatec.test" => Some(Entry {
                    id: "CN=Alice".into(),
                    unique: vec!["A-1".into()],
                    name: Some("Alice".into()),
                    display_name: Some("Alice A.".into()),
                }),
                "unnamed" => Some(Entry {
                    id: "CN=X".into(),
                    unique: vec![],
                    name: None,
                    display_name: None,
                }),
                _ => None,
            })
        }

        async fn accepts(&mut self, entry: &Entry, password: &str) -> Result<bool> {
            self.asked.lock().unwrap().push(entry.id.clone());
            if let Some(others) = &self.together {
                others.wait().await;
                if password == "right" {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
            self.step(Step::Accept).await?;
            Ok(password == "right")
        }

        async fn groups(&mut self, entry: &Entry) -> Result<Vec<String>> {
            self.step(Step::Groups).await?;
            Ok(vec![format!("Group of {}", entry.id)])
        }

        async fn close(&mut self) {
            let _ = self.step(Step::Close).await;
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Saved {
        external_id: String,
        username: String,
        display_name: String,
        groups: Vec<String>,
    }

    #[derive(Default)]
    struct Memory {
        failures: Mutex<BTreeMap<String, i64>>,
        saved: Mutex<Vec<Saved>>,
        renamed: Mutex<Vec<(String, String)>>,
        disabled: bool,
    }

    impl Memory {
        fn failures(&self) -> Vec<(String, i64)> {
            self.failures.lock().unwrap().clone().into_iter().collect()
        }

        async fn login(&self, directory: &Fake, username: &str, password: &str) -> Result<()> {
            let guess = Guess { accounts: self, username, password };
            let gate = Semaphore::new(SIMULTANEOUS * 4);
            login(directory, &gate, &guess).await.map(|_| ())
        }
    }

    #[async_trait]
    impl Accounts for Memory {
        async fn failed_sign_ins(&self, username: &str, _: i32) -> db::Result<i64> {
            Ok(self.failures.lock().unwrap().get(username).copied().unwrap_or(0))
        }

        async fn locked_sign_ins(&self, _: i32, failures: i64) -> db::Result<i64> {
            let names = self.failures.lock().unwrap();
            Ok(names.values().filter(|n| **n >= failures).count() as i64)
        }

        async fn sign_in_failed(&self, username: &str) -> db::Result<()> {
            *self.failures.lock().unwrap().entry(username.into()).or_default() += 1;
            Ok(())
        }

        async fn rename_identity(&self, _: &str, from: &str, to: &str) -> db::Result<()> {
            self.renamed.lock().unwrap().push((from.into(), to.into()));
            Ok(())
        }

        async fn save_identity(&self, new: &NewIdentity<'_>) -> db::Result<(Uuid, bool)> {
            assert_eq!(new.provider, "ldap");
            self.saved.lock().unwrap().push(Saved {
                external_id: new.external_id.into(),
                username: new.username.into(),
                display_name: new.display_name.into(),
                groups: new.groups.to_vec(),
            });
            Ok((Uuid::nil(), self.disabled))
        }

        async fn token(&self, _: &[u8]) -> db::Result<Option<TokenHolder>> {
            unreachable!()
        }

        async fn token_by_id(&self, _: Uuid) -> db::Result<Option<TokenHolder>> {
            unreachable!()
        }

        async fn session(&self, _: &[u8], _: Option<&str>) -> db::Result<Option<SessionHolder>> {
            unreachable!()
        }

        async fn grants(&self, _: Uuid, _: &str) -> db::Result<Vec<GrantRecord>> {
            unreachable!()
        }

        async fn custom_roles(&self, _: &str) -> db::Result<Vec<db::CustomRoleRecord>> {
            unreachable!()
        }

        async fn person_active(&self, _: Uuid) -> db::Result<bool> {
            unreachable!()
        }

        async fn projects_of(&self, _: &str) -> db::Result<Vec<String>> {
            unreachable!()
        }

        async fn end_session(&self, _: &[u8]) -> db::Result<()> {
            unreachable!()
        }

        async fn local_account(&self, _: &str) -> db::Result<Option<(Uuid, Option<String>)>> {
            unreachable!()
        }

        async fn finish_flow(&self, _: &[u8]) -> db::Result<bool> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn a_person_has_one_account_under_all_names() {
        let (directory, accounts) = (Fake::default(), Memory::default());
        for name in ["alice", "alice@biatec.test", "unnamed"] {
            accounts.login(&directory, name, "right").await.unwrap();
        }
        let saved = |name: &str, external_id: &str, display_name: &str, group: &str| Saved {
            external_id: external_id.into(),
            username: name.into(),
            display_name: display_name.into(),
            groups: vec![group.into()],
        };
        let alice = saved("alice", "guid:a-1", "Alice A.", "group of cn=alice");
        let unnamed = saved("unnamed", "unnamed", "unnamed", "group of cn=x");
        assert_eq!(*accounts.saved.lock().unwrap(), [alice.clone(), alice, unnamed]);
        assert_eq!(accounts.failures(), []);
        // Only the account with a stable id has something to move.
        let moved = ("alice".to_owned(), "guid:a-1".to_owned());
        assert_eq!(*accounts.renamed.lock().unwrap(), [moved.clone(), moved]);
    }

    /// The rest wait for a turn, or learn that the directory is busy.
    #[tokio::test(start_paused = true)]
    async fn only_so_many_sign_ins_ask_the_directory_together() {
        let (gate, accounts) = (Semaphore::new(2), Memory::default());
        let directory = Fake { silent: Some(Step::Find), ..Default::default() };
        let guess = Guess { accounts: &accounts, username: "alice", password: "right" };
        let answers = join_all((0..3).map(|_| login(&directory, &gate, &guess))).await;
        // Two wait for the answer of the directory, and the third did not get a turn.
        assert!(answers.iter().all(|a| matches!(a, Err(Error::Unavailable(_)))));
        assert_eq!(gate.available_permits(), 2);
        assert_eq!(accounts.failures(), []);
    }

    #[tokio::test]
    async fn wrong_passwords_count_under_all_names() {
        let (directory, accounts) = (Fake::default(), Memory::default());
        for name in ["alice", "alice@biatec.test"].repeat(5) {
            let answer = accounts.login(&directory, name, "wrong").await;
            assert!(matches!(answer, Err(Error::InvalidCredentials)), "{answer:?}");
        }
        assert_eq!(accounts.failures(), [("alice".into(), 10), ("alice@biatec.test".into(), 5)]);
        for name in ["alice", "alice@biatec.test"] {
            let answer = accounts.login(&directory, name, "right").await;
            assert!(matches!(answer, Err(Error::TooManyAttempts)), "{answer:?}");
        }
        // The directory did not see the last ones, so it does not lock the account either.
        assert_eq!(directory.asked.lock().unwrap().len(), 10);
        assert!(accounts.saved.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn people_that_nobody_knows_count_too() {
        let (directory, accounts) = (Fake::default(), Memory::default());
        let answer = accounts.login(&directory, "nobody", "right").await;
        assert!(matches!(answer, Err(Error::InvalidCredentials)), "{answer:?}");
        accounts.login(&directory, "unnamed", "wrong").await.unwrap_err();
        assert_eq!(
            accounts.failures(),
            [("cn=x".into(), 1), ("nobody".into(), 1), ("unnamed".into(), 1)]
        );
    }

    /// All of them start below the limit. One is right, and must not learn it.
    #[tokio::test(start_paused = true)]
    async fn many_guesses_at_once_tell_nothing() {
        let together = Some(Arc::new(Barrier::new(30)));
        let (directory, accounts) = (Fake { together, ..Default::default() }, Memory::default());
        let guesses = (0..30).map(|n| {
            let password = if n == 29 { "right" } else { "wrong" };
            accounts.login(&directory, "alice", password)
        });
        let answers = join_all(guesses).await;
        assert_eq!(directory.asked.lock().unwrap().len(), 30);
        let count = |wanted: fn(&Error) -> bool| {
            answers.iter().filter(|a| a.as_ref().is_err_and(wanted)).count()
        };
        assert_eq!(count(|e| matches!(e, Error::InvalidCredentials)), 10);
        assert_eq!(count(|e| matches!(e, Error::TooManyAttempts)), 20);
        assert!(accounts.saved.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_right_password_of_a_disabled_account_looks_wrong() {
        let accounts = Memory { disabled: true, ..Default::default() };
        let answer = accounts.login(&Fake::default(), "alice", "right").await;
        assert!(matches!(answer, Err(Error::InvalidCredentials)), "{answer:?}");
        assert_eq!(accounts.failures(), [("alice".into(), 1)]);
    }

    /// Nobody is locked out by an outage.
    #[tokio::test(start_paused = true)]
    async fn a_directory_that_does_not_decide_counts_nothing() {
        for step in [Step::Connect, Step::Find, Step::Accept, Step::Groups] {
            let silent = Fake { silent: Some(step), ..Default::default() };
            let broken = Fake { broken: Some(step), ..Default::default() };
            for (directory, seconds) in [(silent, 15), (broken, 0)] {
                let (accounts, start) = (Memory::default(), Instant::now());
                let answer = accounts.login(&directory, "alice", "right").await;
                assert!(matches!(answer, Err(Error::Unavailable(_))), "{answer:?}");
                assert_eq!(start.elapsed().as_secs(), seconds);
                assert_eq!(accounts.failures(), []);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn nobody_waits_long_for_the_goodbye() {
        let directory = Fake { silent: Some(Step::Close), ..Default::default() };
        let start = Instant::now();
        Memory::default().login(&directory, "alice", "right").await.unwrap();
        assert_eq!(start.elapsed().as_secs(), 1);
    }
}

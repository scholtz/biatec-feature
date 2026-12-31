use async_trait::async_trait;

use super::Result;

/// Removes what nobody needs any more. Safe to run on every replica.
#[async_trait]
pub trait Housekeeping: Send + Sync {
    /// Returns how many there were.
    async fn remove(&self, outdated: Outdated) -> Result<u64>;

    /// Deletes some events and counts of projects and environments that are gone, at most
    /// `limit`, and returns how many. A new one can have the key of an old one, and keeps its own events.
    async fn erase_metrics(&self, limit: i64) -> Result<u64>;

    /// The same for exposures of experiments that are gone.
    async fn erase_exposures(&self, limit: i64) -> Result<u64>;

    /// In order.
    async fn project_keys(&self) -> Result<Vec<String>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outdated {
    Sessions,
    /// Sign-ins with a provider.
    Flows,
    SignInFailures,
    EventBatches,
    Edges,
    Usage,
    /// Sums of API requests.
    Requests,
    Invitations,
    /// Messages to webhooks, also those that were never sent.
    Deliveries,
    /// Counts of the events that a project has stored in a day.
    EventCounts,
    /// The operator's own experiments may run longer, so these two are only the events of
    /// other organizations.
    Metrics,
    Exposures,
    /// People that left the public service. A new sign-in creates the account again.
    People,
    /// Notes about what is gone, kept for what a replica of the previous version still adds.
    Erasures,
    /// Changes that were applied, failed or cancelled.
    Schedules,
    /// The operator's own note of who created or deleted an organization, and when.
    OperatorLog,
}

impl Outdated {
    pub const ALL: [Self; 16] = [
        Self::Sessions,
        Self::Flows,
        Self::SignInFailures,
        Self::EventBatches,
        Self::Edges,
        Self::Usage,
        Self::Requests,
        Self::Invitations,
        Self::Deliveries,
        Self::EventCounts,
        Self::Metrics,
        Self::Exposures,
        Self::People,
        Self::Erasures,
        Self::Schedules,
        Self::OperatorLog,
    ];

    /// How many days it is kept, after it was used last or has expired.
    pub fn days(self) -> i32 {
        match self {
            Self::Sessions | Self::Flows | Self::Invitations | Self::EventCounts => 0,
            Self::SignInFailures | Self::Edges | Self::Erasures => 1,
            // An edge that was cut off sends its last batch again, and it must not be billed twice.
            Self::EventBatches => 14,
            Self::Deliveries => 7,
            Self::People => 30,
            Self::Metrics | Self::Exposures | Self::Schedules => 90,
            // As long as the daily numbers of a year can be looked at. What an invoice says, it
            // keeps itself.
            Self::Usage | Self::Requests => 400,
            // The privacy notice names this.
            Self::OperatorLog => 3 * 365,
        }
    }
}

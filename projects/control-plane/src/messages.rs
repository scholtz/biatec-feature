//! Texts of the API in the language of the caller.
//!
//! The compiler checks the parameters of a message, and a test checks that
//! every language has all messages with the same parameters.

use std::collections::HashMap;
use std::fmt;
use std::sync::LazyLock;

use axum::extract::Request;
use axum::http::{HeaderValue, header};
use axum::middleware::Next;
use axum::response::Response;
use biatec_engine::RuleError;
use biatec_engine::{DefinitionError, EvaluationError, MAX_DEFINITION_BYTES, MAX_DEPTH, MAX_FLAGS};

macro_rules! locales {
    ($($code:literal)*) => {
        const LOCALES: &[(&str, &str)] =
            &[$(($code, include_str!(concat!("../locales/", $code, ".json")))),*];
    };
}
// English is first, because it is the default.
locales! {
    "en" "ar" "cs" "de" "es" "fr" "hi" "id" "it" "ja" "ko" "pl" "pt" "ru" "sk" "tr" "zh"
}

/// The codes of the languages, English first.
pub fn languages() -> impl Iterator<Item = &'static str> {
    LOCALES.iter().map(|(code, _)| *code)
}

/// Part of a message: text that is the same in all languages, or a message.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    Message(Box<Message>),
}

impl From<&str> for Part {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<&String> for Part {
    fn from(text: &String) -> Self {
        Self::Text(text.clone())
    }
}

impl From<String> for Part {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<Message> for Part {
    fn from(message: Message) -> Self {
        Self::Message(Box::new(message))
    }
}

macro_rules! messages {
    ($($name:ident $({ $($field:ident),+ })?,)*) => {
        /// The names are the keys in `locales/*.json`.
        #[derive(Debug, Clone, PartialEq)]
        pub enum Message { $($name $({ $($field: Part),+ })?,)* }

        impl Message {
            fn parts(&self) -> (&'static str, Vec<(&'static str, &Part)>) {
                match self {
                    $(Self::$name $({ $($field),+ })? =>
                        (stringify!($name), vec![$($((stringify!($field), $field)),+)?]),)*
                }
            }
        }

        #[cfg(test)]
        const ALL: &[(&str, &[&str])] =
            &[$((stringify!($name), &[$($(stringify!($field)),+)?])),*];
    };
}

messages! {
    // Requests and sign-in
    SignInRequired,
    InvalidCredentials,
    TooManyAttempts,
    ApprovalRequired,
    ServiceUnavailable,
    InternalError,
    InvalidBody { detail },
    HeaderMissing { header },
    UnknownSignInMethod,
    SignInMethodNotFound,
    AddressNotFound,
    ItemNotFound,
    AlreadyExists,
    ReferenceInvalid,
    ValueNotStorable,
    // Permissions
    RoleRequired { role },
    ProjectRoleRequired { role, project },
    EnvironmentRoleRequired { role, project, environment },
    RoleViewer,
    RoleEditor,
    RoleApprover,
    RoleAdmin,
    // Users
    UserNameRequired,
    PasswordTooShort,
    PasswordInDirectory,
    CannotDisableYourself,
    UserOrGroupRequired,
    LastAdministrator,
    RoleInUse { count },
    RoleChanged,
    // Organizations
    OperatorRequired,
    PersonRequired,
    SignUpClosed,
    NameLength,
    OrganizationNotConfirmed,
    BillingNotOffered,
    TermsRequired,
    BillingCountry { countries },
    InvalidBillingField { field },
    InvoiceClosed,
    ScheduleAuthorLostRight,
    InvitationInvalid,
    LimitReached { limit },
    DailyLimitReached { limit },
    MonthlyOrganizationsReached { limit },
    FeedbackInvalid,
    WarehouseField { field },
    WarehouseFailed { problem },
    WarehouseSettingsRefused,
    WarehouseUnreachable,
    WarehouseRefused { status },
    WarehouseMissingTable { table },
    WarehouseColumns { table },
    WarehouseRows,
    WarehouseInternal,
    FeedbackLimit { limit },
    NotInOrganization,
    WebhookUrlInvalid,
    GitSourceUrl,
    GitSourceToken,
    GitSourceTokenAgain,
    GitSourceProtected,
    WebhookDisabled,
    // Projects and environments
    InvalidKey,
    ProjectNotFound { project },
    EnvironmentNotFound { environment },
    OwnProject,
    ProjectHasLiveFlags { count },
    EnvironmentProtected,
    // Flags and segments
    InvalidFlagKey,
    InvalidSegmentKey,
    KeysDiffer,
    FlagNotFound { flag },
    FlagExists { flag },
    FlagNotArchived,
    SegmentNotFound { segment },
    ChangedMeanwhile { current, expected },
    ExperimentLocksSplit { experiment },
    ExperimentLocksFlag,
    RolloutChanged { flag },
    // Schedules
    ScheduleTimeInvalid,
    ScheduleInPast,
    ScheduleTooFar,
    ScheduleNotWaiting,
    ScheduleNotPaused,
    ScheduleNotRollout,
    RolloutNotTurnedBack { flag },
    ScheduleAlreadyPaused,
    RolloutSteps { max },
    RolloutBase { flag },
    RolloutVariant { variant },
    RolloutPercent,
    RolloutOrder,
    GuardMetrics { max },
    GuardUnits { min, max },
    GuardLastStep,
    GuardOnlyInRollout,
    // Change requests
    ProposalIncomplete,
    RequestNotOpen,
    SecondPersonRequired,
    PersonUnknown,
    MailNotSetUp,
    MailTooSoon,
    // Experiments
    ExperimentsOff,
    MetricRequired,
    MetricEventLength,
    ExperimentNotFound { experiment },
    ExperimentNotDraft,
    ImportEvents { max },
    ImportUnit,
    ImportEventName { event },
    ImportValue,
    ImportTime,
    ExperimentStopped,
    ExperimentNeedsSplit,
    ExperimentNeedsControl,
    ExperimentNotRunning,
    ExperimentRunning,
    // Mistakes in a configuration
    InEnvironment { environment, problem },
    InFlag { flag, problem },
    InSegment { segment, problem },
    VariantRequired,
    VariantNameLength { variant },
    VariantType { variant },
    VariantNotFound { variant },
    UnknownVariantResult { flag, variant },
    WeightSum { total, expected },
    CustomNeedsVariant,
    ConditionRequired,
    AttributeRequired,
    ValueRequired { attribute },
    ValueNotText { attribute },
    ValueNotNumber { attribute },
    NotANumber { value },
    NotATime { value },
    MetadataLimits,
    MetadataValue { name },
    MetadataReserved { name },
    SegmentInSegment,
    DefinitionNeedsFlags,
    UnknownVariantType,
    DefinitionTooLarge { size, limit },
    TooManyFlags { count, limit },
    InvalidJson { detail },
    DefaultVariantNotFound { variant },
    RuleTooDeep { limit },
    RuleTooLarge,
    TooManySteps { flag },
    UnknownEvaluator { name },
    OneOperatorRequired,
    UnknownOperator { operator },
}

type Catalog = HashMap<String, String>;

static CATALOGS: LazyLock<Vec<(&str, Catalog)>> = LazyLock::new(|| {
    let parse = |text| serde_json::from_str(text).expect("a test reads all catalogs");
    LOCALES.iter().map(|(code, text)| (*code, parse(text))).collect()
});

impl Message {
    /// Whether a snapshot has too many bytes, in whichever environment.
    pub fn is_too_large(&self) -> bool {
        match self {
            Self::DefinitionTooLarge { .. } => true,
            Self::InEnvironment { problem: Part::Message(problem), .. } => problem.is_too_large(),
            _ => false,
        }
    }

    fn render(&self, catalog: &Catalog) -> String {
        let (name, parts) = self.parts();
        let mut rest = catalog.get(name).map_or(name, String::as_str);
        let mut out = String::new();
        // In one pass, so that a value with braces is not replaced again.
        while let Some((before, (field, after))) =
            rest.split_once('{').and_then(|(b, r)| Some((b, r.split_once('}')?)))
        {
            out += before;
            match parts.iter().find(|(name, _)| *name == field) {
                Some((_, Part::Text(text))) => out += text,
                Some((_, Part::Message(message))) => out += &message.render(catalog),
                None => {}
            }
            rest = after;
        }
        out + rest
    }

    /// Text in a language, English for one that does not exist.
    pub fn in_language(&self, code: &str) -> String {
        let index = LOCALES.iter().position(|(known, _)| *known == code).unwrap_or(0);
        self.render(&CATALOGS[index].1)
    }

    /// Text in the language of the current request.
    pub fn localized(&self) -> String {
        self.render(&CATALOGS[LOCALE.try_with(|l| *l).unwrap_or(0)].1)
    }
}

/// English, for logs.
impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render(&CATALOGS[0].1))
    }
}

impl From<RuleError> for Message {
    fn from(error: RuleError) -> Self {
        match error {
            RuleError::Json(detail) => Self::InvalidJson { detail: detail.into() },
            RuleError::NoVariants => Self::VariantRequired,
            RuleError::UnknownDefault(v) => Self::DefaultVariantNotFound { variant: v.into() },
            RuleError::TooDeep => Self::RuleTooDeep { limit: MAX_DEPTH.to_string().into() },
            RuleError::TooLarge => Self::RuleTooLarge,
            RuleError::UnknownEvaluator(name) => Self::UnknownEvaluator { name: name.into() },
            RuleError::NotOneOperator => Self::OneOperatorRequired,
            RuleError::UnknownOperator(op) => Self::UnknownOperator { operator: op.into() },
        }
    }
}

impl From<DefinitionError> for Message {
    fn from(error: DefinitionError) -> Self {
        match error {
            DefinitionError::TooLarge(size) => Self::DefinitionTooLarge {
                size: size.to_string().into(),
                limit: MAX_DEFINITION_BYTES.to_string().into(),
            },
            DefinitionError::TooManyFlags(count) => Self::TooManyFlags {
                count: count.to_string().into(),
                limit: MAX_FLAGS.to_string().into(),
            },
            DefinitionError::Json(detail) => Self::InvalidJson { detail: detail.into() },
            DefinitionError::Flag { flag, error } => {
                Self::InFlag { flag: flag.into(), problem: Self::from(error).into() }
            }
        }
    }
}

impl From<EvaluationError> for Message {
    fn from(error: EvaluationError) -> Self {
        match error {
            EvaluationError::TooManySteps(flag) => Self::TooManySteps { flag: flag.into() },
            EvaluationError::FlagNotFound(flag) => Self::FlagNotFound { flag: flag.into() },
            EvaluationError::InvalidFlag { flag, error } => {
                Self::InFlag { flag: flag.into(), problem: Self::from(error).into() }
            }
            EvaluationError::UnknownVariant { flag, variant } => {
                Self::UnknownVariantResult { flag: flag.into(), variant: variant.into() }
            }
        }
    }
}

tokio::task_local! {
    /// Index in `LOCALES`.
    static LOCALE: usize;
}

/// Best supported language of an `Accept-Language` header.
fn negotiate(header: &str) -> usize {
    let mut best = (0.0, 0);
    for item in header.split(',') {
        let mut fields = item.split(';').map(str::trim);
        let tag = fields.next().unwrap_or_default();
        let language = tag.split('-').next().unwrap_or_default();
        let quality =
            fields.find_map(|f| f.strip_prefix("q=")).map_or(Some(1.0), |q| q.parse().ok());
        let known = LOCALES.iter().position(|(code, _)| code.eq_ignore_ascii_case(language));
        // The first of equal languages wins.
        if let (Some(index), Some(quality)) = (known, quality)
            && quality > best.0
        {
            best = (quality, index);
        }
    }
    best.1
}

/// Makes the language of the caller available to `Message::localized`.
pub async fn localize(request: Request, next: Next) -> Response {
    let accepted = request.headers().get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok());
    let index = negotiate(accepted.unwrap_or_default());
    let mut response = LOCALE.scope(index, next.run(request)).await;
    if response.status().is_client_error() || response.status().is_server_error() {
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_LANGUAGE, HeaderValue::from_static(LOCALES[index].0));
        headers.append(header::VARY, HeaderValue::from_static("accept-language"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names in braces, sorted.
    fn placeholders(text: &str) -> Vec<&str> {
        let mut names: Vec<_> =
            text.split('{').skip(1).map(|part| part.split_once('}').unwrap().0).collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn every_language_is_complete() {
        for (code, catalog) in CATALOGS.iter() {
            for (name, fields) in ALL {
                let text = catalog.get(*name).unwrap_or_else(|| panic!("{code}: no {name}"));
                let mut fields = fields.to_vec();
                fields.sort_unstable();
                assert_eq!(placeholders(text), fields, "{code}: {name}");
            }
            assert_eq!(catalog.len(), ALL.len(), "{code} has unknown messages");
        }
        let files = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/locales")).unwrap();
        assert_eq!(files.count(), LOCALES.len(), "a file in locales is not registered");
    }

    #[test]
    fn nested_messages_and_braces() {
        let problem = Message::VariantNotFound { variant: "{flag}".into() };
        let message = Message::InFlag { flag: "new".into(), problem: problem.into() };
        assert_eq!(message.to_string(), "flag 'new': variant '{flag}' does not exist");
    }

    #[test]
    fn languages_are_negotiated() {
        let code = |header| LOCALES[negotiate(header)].0;
        for header in ["", "xx", "en-US,en;q=0.9", "*", "xx;q=1,en;q=broken"] {
            assert_eq!(code(header), "en", "{header}");
        }
        assert_eq!(code("sk-SK,sk;q=0.9,en;q=0.8"), "sk");
        assert_eq!(code("xx, en;q=0.5, CS;q=0.7"), "cs");
        assert_eq!(code("pt-BR"), "pt");
    }
}

//! Google BigQuery over its REST interface, signed in with the key of a service account. The
//! hosts are Google's: an administrator chooses only the project and the dataset.

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use biatec_proto::sha256;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::{Client, Response, Url, redirect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;
use tokio::sync::Mutex;

use super::{Table, Warehouse, WarehouseError, hex, start_of};
use crate::db::WarehouseRecord;

/// The narrowest scope that allows both looking for a table and inserting.
const SCOPE: &str = "https://www.googleapis.com/auth/bigquery";
/// Seconds that a signed request for a token is valid, the most that Google allows.
const VALID: i64 = 3600;
/// An answer that lists no refused rows is far shorter.
const ANSWER: usize = 64 * 1024;

/// Where BigQuery and its sign-in are.
#[derive(Debug, Clone)]
pub struct Google {
    pub api: String,
    pub token: String,
}

impl Default for Google {
    fn default() -> Self {
        Self {
            api: "https://bigquery.googleapis.com".into(),
            token: "https://oauth2.googleapis.com/token".into(),
        }
    }
}

#[derive(Deserialize)]
struct Settings {
    project: String,
    dataset: String,
    client_email: String,
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    scope: &'a str,
    aud: &'a str,
    iat: i64,
    exp: i64,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    expires_in: i64,
}

pub struct BigQuery {
    client: Client,
    google: Google,
    settings: Settings,
    key: EncodingKey,
    /// And until when it is used.
    token: Mutex<Option<(String, i64)>>,
}

impl BigQuery {
    pub fn open(google: &Google, warehouse: &WarehouseRecord) -> Result<Self, WarehouseError> {
        let settings =
            serde_json::from_str(&warehouse.settings).map_err(|_| WarehouseError::Settings)?;
        let key = EncodingKey::from_rsa_pem(warehouse.secret.as_bytes())
            .map_err(|_| WarehouseError::Settings)?;
        let client = Client::builder()
            .user_agent("Biatec-Feature-Export")
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|_| WarehouseError::Settings)?;
        Ok(Self { client, google: google.clone(), settings, key, token: Mutex::new(None) })
    }

    async fn token(&self) -> Result<String, WarehouseError> {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let mut held = self.token.lock().await;
        if let Some((token, _)) = held.as_ref().filter(|(_, until)| *until > now) {
            return Ok(token.clone());
        }
        let claims = Claims {
            iss: &self.settings.client_email,
            scope: SCOPE,
            aud: &self.google.token,
            iat: now,
            exp: now + VALID,
        };
        let assertion = jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key)
            .map_err(|_| WarehouseError::Settings)?;
        let form = [
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", assertion.as_str()),
        ];
        let answer = self.client.post(&self.google.token).form(&form).send().await;
        let answer = accepted(answer.map_err(|_| WarehouseError::Unreachable)?)?;
        let token: Token = serde_json::from_slice(&start_of(answer, ANSWER).await?)
            .map_err(|_| WarehouseError::Unreachable)?;
        // A new one some minutes before this one ends.
        *held = Some((token.access_token.clone(), now + token.expires_in - 300));
        Ok(token.access_token)
    }

    /// The address of a table of the dataset, then `more`.
    fn table(&self, table: Table, more: &[&str]) -> Result<Url, WarehouseError> {
        let mut url = Url::parse(&self.google.api).map_err(|_| WarehouseError::Settings)?;
        let Settings { project, dataset, .. } = &self.settings;
        let path = ["bigquery", "v2", "projects", project, "datasets", dataset, "tables"];
        url.path_segments_mut()
            .map_err(|()| WarehouseError::Settings)?
            .extend(path)
            .push(table.name())
            .extend(more);
        Ok(url)
    }
}

/// A name for each row from what it is about, and not from what can still change, such as a
/// count: with it queries show the latest of each row once. An event has nothing but its
/// content, so equal ones are numbered.
fn names(table: Table, rows: &[Value]) -> Vec<String> {
    let fields: &[&str] = match table {
        // Not `at`: a late event can move the first exposure.
        Table::Exposures => &["project", "environment", "experiment_id", "unit"],
        Table::Events => &["project", "environment", "name", "unit", "value", "at"],
        Table::Evaluations => &["project", "environment", "flag", "variant", "day"],
    };
    let mut seen = HashMap::<String, u32>::new();
    rows.iter()
        .map(|row| {
            let mut about: Vec<&Value> = fields.iter().map(|field| &row[*field]).collect();
            // Only when there are some, so that other rows keep their names.
            about.extend(row.get("fields"));
            let about = json!(about).to_string();
            let number = seen.entry(about.clone()).or_default();
            *number += 1;
            hex(&sha256(format!("{about}:{number}"))[..16])
        })
        .collect()
}

/// A time of the program, which is in UTC, as `2027-01-31 12:00:00.5`: streaming inserts
/// document a space and no offset. The fraction is part of the canonical form of SQL.
fn written(at: &str) -> String {
    at.trim_end_matches("+00:00").replacen('T', " ", 1)
}

fn accepted(answer: Response) -> Result<Response, WarehouseError> {
    match answer.status() {
        status if status.is_success() => Ok(answer),
        status => Err(WarehouseError::Refused(status.as_u16())),
    }
}

#[async_trait]
impl Warehouse for BigQuery {
    async fn check(&self) -> Result<(), WarehouseError> {
        let token = self.token().await?;
        for table in Table::ALL {
            let request = self.client.get(self.table(table, &[])?).bearer_auth(&token);
            let answer = request.send().await.map_err(|_| WarehouseError::Unreachable)?;
            if answer.status() == reqwest::StatusCode::NOT_FOUND {
                return Err(WarehouseError::MissingTable(table.name()));
            }
            let found = start_of(accepted(answer)?, ANSWER).await?;
            let found: Value = serde_json::from_slice(&found)
                .map_err(|_| WarehouseError::Columns(table.name()))?;
            let fields = found["schema"]["fields"].as_array().map(Vec::as_slice);
            let has = |column: &str| {
                // BigQuery takes names without regard to case.
                fields.unwrap_or_default().iter().any(|field| {
                    field["name"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(column))
                })
            };
            // And those that name a row and tell when it was sent.
            let columns = table.columns().iter().chain(&["row_id", "sent_at"]);
            if !columns.copied().all(has) {
                return Err(WarehouseError::Columns(table.name()));
            }
        }
        Ok(())
    }

    async fn insert(
        &self,
        table: Table,
        token: &str,
        rows: &[Value],
    ) -> Result<(), WarehouseError> {
        let sent_at = OffsetDateTime::now_utc().unix_timestamp();
        let rows: Vec<Value> = names(table, rows)
            .into_iter()
            .zip(rows)
            .enumerate()
            .map(|(index, (name, row))| {
                let mut row = row.clone();
                if let Some(fields) = row.as_object_mut() {
                    if let Some(at) = fields.get("at").and_then(Value::as_str) {
                        let at = written(at);
                        fields.insert("at".into(), at.into());
                    }
                    fields.insert("row_id".into(), name.into());
                    fields.insert("sent_at".into(), sent_at.into());
                }
                // The same for the same batch only, so that a row that has changed since is
                // not left out. BigQuery remembers it for about a minute.
                let insert = hex(&sha256(format!("{token}:{index}"))[..16]);
                json!({ "insertId": insert, "json": row })
            })
            .collect();
        let bearer = self.token().await?;
        let request = self.client.post(self.table(table, &["insertAll"])?).bearer_auth(bearer);
        // A table that was created without an optional column keeps working.
        let body = json!({ "rows": rows, "ignoreUnknownValues": true });
        let answer = request.json(&body).send().await;
        let answer = accepted(answer.map_err(|_| WarehouseError::Unreachable)?)?;
        // Refused rows are told with the status of success.
        let told: Value = serde_json::from_slice(&start_of(answer, ANSWER).await?)
            .map_err(|_| WarehouseError::Rows)?;
        match told.get("insertErrors").and_then(Value::as_array) {
            Some(errors) if !errors.is_empty() => Err(WarehouseError::Rows),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_have_the_documented_form() {
        let time = crate::db::Timestamp::from_unix_micros(1_500_000).to_string();
        assert_eq!(written(&time), "1970-01-01 00:00:01.5");
    }

    #[test]
    fn a_row_keeps_its_name_when_its_count_changes() {
        let row = |flag: &str, count: i64| json!({"flag": flag, "count": count});
        let before = names(Table::Evaluations, &[row("a", 1), row("b", 1)]);
        let after = names(Table::Evaluations, &[row("a", 2), row("b", 1)]);
        assert_eq!(before, after);
        assert_ne!(before[0], before[1]);
        // Two equal events are two.
        let events = names(Table::Events, &[json!({"name": "buy"}), json!({"name": "buy"})]);
        assert_ne!(events[0], events[1]);
    }
}

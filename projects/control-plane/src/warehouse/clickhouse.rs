//! ClickHouse over its HTTP interface. The statements are those of ClickHouse, which is the
//! customer's, not the storage of this program.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::CONTENT_LENGTH;
use reqwest::{Client, Response, Url, redirect};
use serde::Deserialize;
use serde_json::Value;

use super::{Table, Warehouse, WarehouseError, start_of};
use crate::db::WarehouseRecord;
use crate::webhooks::{Public, Targets};

#[derive(Deserialize)]
struct Settings {
    url: String,
    database: String,
    username: String,
}

pub struct ClickHouse {
    client: Client,
    url: Url,
    database: String,
    username: String,
    password: String,
}

impl ClickHouse {
    pub fn open(targets: Targets, warehouse: &WarehouseRecord) -> Result<Self, WarehouseError> {
        let settings: Settings =
            serde_json::from_str(&warehouse.settings).map_err(|_| WarehouseError::Settings)?;
        let url = targets
            .check(&warehouse.organization, &settings.url)
            .ok_or(WarehouseError::Settings)?;
        let mut client = Client::builder()
            .user_agent("Biatec-Feature-Export")
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60));
        if !targets.allows_private(&warehouse.organization) {
            // A proxy would resolve the names itself.
            client = client.no_proxy().dns_resolver(Arc::new(Public));
        }
        Ok(Self {
            client: client.build().map_err(|_| WarehouseError::Settings)?,
            url,
            database: settings.database,
            username: settings.username,
            password: warehouse.secret.clone(),
        })
    }

    async fn run(&self, query: &[(&str, &str)], body: String) -> Result<Response, WarehouseError> {
        let request = self
            .client
            .post(self.url.clone())
            .query(&[("database", self.database.as_str())])
            .query(query)
            .header("X-ClickHouse-User", &self.username)
            .header("X-ClickHouse-Key", &self.password)
            // ClickHouse refuses a request without it, and none is sent for an empty body.
            .header(CONTENT_LENGTH, body.len())
            .body(body);
        let answer = request.send().await.map_err(|_| WarehouseError::Unreachable)?;
        if !answer.status().is_success() {
            return Err(WarehouseError::Refused(answer.status().as_u16()));
        }
        Ok(answer)
    }
}

/// A value of the type of the column.
fn empty(column: &str) -> &'static str {
    match column {
        "value" | "count" => "0",
        "multiple" => "false",
        "at" => "now64(6)",
        "day" => "today()",
        _ => "''",
    }
}

#[async_trait]
impl Warehouse for ClickHouse {
    async fn check(&self) -> Result<(), WarehouseError> {
        for table in Table::ALL {
            let query = format!("EXISTS TABLE {} FORMAT TabSeparated", table.name());
            let answer = self.run(&[("query", &query)], String::new()).await?;
            if start_of(answer, 100).await?.trim_ascii() != b"1" {
                return Err(WarehouseError::MissingTable(table.name()));
            }
            // Inserts nothing, but only with the right to insert and with these columns.
            let columns = table.columns();
            let values: Vec<&str> = columns.iter().map(|column| empty(column)).collect();
            let query = format!(
                "INSERT INTO {} ({}) SELECT {} WHERE 0",
                table.name(),
                columns.join(", "),
                values.join(", ")
            );
            self.run(&[("query", &query)], String::new()).await.map_err(|error| match error {
                // 401 and 403 say that it is the rights.
                WarehouseError::Refused(status) if status != 401 && status != 403 => {
                    WarehouseError::Columns(table.name())
                }
                error => error,
            })?;
        }
        Ok(())
    }

    async fn insert(
        &self,
        table: Table,
        token: &str,
        rows: &[Value],
    ) -> Result<(), WarehouseError> {
        let query = format!("INSERT INTO {} FORMAT JSONEachRow", table.name());
        let body = rows.iter().map(|row| format!("{row}\n")).collect();
        let parameters = [
            ("query", query.as_str()),
            // Times such as 2027-01-31T12:00:00+00:00.
            ("date_time_input_format", "best_effort"),
            ("insert_deduplication_token", token),
            // Collected inserts are not deduplicated by their token.
            ("async_insert", "0"),
            // So that the status also tells of what fails late.
            ("wait_end_of_query", "1"),
        ];
        self.run(&parameters, body).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_start_of_a_long_answer_is_kept() {
        let long = axum::http::Response::new(vec![b'1'; 1_000_000]);
        assert_eq!(start_of(Response::from(long), 100).await.unwrap().len(), 101);
    }
}

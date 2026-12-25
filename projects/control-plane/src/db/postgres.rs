use std::time::Duration;

use sqlx::postgres::{PgArguments, PgPoolOptions};
use sqlx::{Arguments, PgPool, Postgres};

use super::{Db, Error, Param, Result, Row, Statement};

pub async fn connect(url: &str, connections: u32) -> Result<PgPool> {
    let options =
        PgPoolOptions::new().max_connections(connections).acquire_timeout(Duration::from_secs(5));
    Ok(options.connect(url).await?)
}

/// Migrations only add things, so that the previous version still works with the
/// schema of this one and a rollback is possible.
pub async fn migrate(db: &Db) -> Result<()> {
    let Db::Postgres(pool) = db;
    let mut migrations = sqlx::migrate!();
    let done = migrations.set_ignore_missing(true).run(pool).await;
    done.map_err(|error| Error::Other(error.to_string()))
}

fn arguments(values: Vec<Param>) -> Result<PgArguments> {
    let mut arguments = PgArguments::default();
    for value in values {
        match value {
            Param::Bool(v) => arguments.add(v),
            Param::I32(v) => arguments.add(v),
            Param::I64(v) => arguments.add(v),
            Param::F64(v) => arguments.add(v),
            Param::Text(v) => arguments.add(v),
            Param::Bytes(v) => arguments.add(v),
            Param::Uuid(v) => arguments.add(v),
            Param::Json(v) => arguments.add(v),
            Param::Texts(v) => arguments.add(v),
            Param::I64s(v) => arguments.add(v),
            Param::F64s(v) => arguments.add(v),
        }
        .map_err(|error| Error::Other(error.to_string()))?;
    }
    Ok(arguments)
}

pub async fn all<'c, E>(on: E, statement: Statement) -> Result<Vec<Row>>
where
    E: sqlx::Executor<'c, Database = Postgres>,
{
    let query = sqlx::query_with::<Postgres, _>(statement.sql, arguments(statement.values?)?);
    Ok(query.fetch_all(on).await?.into_iter().map(Row::Postgres).collect())
}

pub async fn first<'c, E>(on: E, statement: Statement) -> Result<Option<Row>>
where
    E: sqlx::Executor<'c, Database = Postgres>,
{
    let query = sqlx::query_with::<Postgres, _>(statement.sql, arguments(statement.values?)?);
    Ok(query.fetch_optional(on).await?.map(Row::Postgres))
}

pub async fn run<'c, E>(on: E, statement: Statement) -> Result<u64>
where
    E: sqlx::Executor<'c, Database = Postgres>,
{
    let query = sqlx::query_with::<Postgres, _>(statement.sql, arguments(statement.values?)?);
    Ok(query.execute(on).await?.rows_affected())
}

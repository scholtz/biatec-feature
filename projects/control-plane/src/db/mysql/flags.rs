use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::Value;
use sqlx::types::Json;

use super::{Session, name};
use crate::db::{FlagRecord, Flags, Result, SegmentRecord, StoredConfig};
use crate::model::{FlagConfig, FlagUpdate, NewFlag, Segment};

#[async_trait]
impl Flags for Session {
    async fn flag(&mut self, project: &str, key: &str) -> Result<Option<FlagRecord>> {
        let row = sqlx::query_as(
            "select project, `key`, type as flag_type, kind, description, owner, tags, variants,
                 client_visible, archived, version, metadata, created_at, updated_at
             from flags where project = ? and `key` = ?",
        );
        Ok(row.bind(project).bind(key).fetch_optional(&mut *self.0).await?)
    }

    async fn variants(
        &mut self,
        project: &str,
        flag: &str,
    ) -> Result<Option<BTreeMap<String, Value>>> {
        let row = sqlx::query_scalar("select variants from flags where project = ? and `key` = ?");
        let row: Option<Json<_>> =
            row.bind(project).bind(flag).fetch_optional(&mut *self.0).await?;
        Ok(row.map(|variants| variants.0))
    }

    async fn insert_flag(&mut self, project: &str, flag: &NewFlag) -> Result<()> {
        sqlx::query(
            "insert into flags (project, `key`, type, kind, description, owner, tags, variants,
                 client_visible, metadata)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(project)
        .bind(&flag.key)
        .bind(name(flag.flag_type)?)
        .bind(name(flag.kind)?)
        .bind(&flag.description)
        .bind(&flag.owner)
        .bind(Json(&flag.tags))
        .bind(Json(&flag.variants))
        .bind(flag.client_visible)
        .bind(Json(&flag.metadata))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn update_flag(&mut self, project: &str, key: &str, update: &FlagUpdate) -> Result<()> {
        sqlx::query(
            "update flags set
                 kind = coalesce(?, kind), description = coalesce(?, description),
                 owner = coalesce(?, owner), tags = coalesce(?, tags),
                 variants = coalesce(?, variants), client_visible = coalesce(?, client_visible),
                 archived = coalesce(?, archived), metadata = coalesce(?, metadata),
                 version = version + 1, updated_at = now(6)
             where project = ? and `key` = ?",
        )
        .bind(update.kind.map(name).transpose()?)
        .bind(&update.description)
        .bind(&update.owner)
        .bind(update.tags.as_ref().map(Json))
        .bind(update.variants.as_ref().map(Json))
        .bind(update.client_visible)
        .bind(update.archived)
        .bind(update.metadata.as_ref().map(Json))
        .bind(project)
        .bind(key)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn delete_flag(&mut self, project: &str, key: &str) -> Result<()> {
        for query in [
            "insert into erasures (experiment)
             select id from experiments where project = ? and flag = ?",
            "delete from flags where project = ? and `key` = ?",
        ] {
            sqlx::query(query).bind(project).bind(key).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    async fn config(
        &mut self,
        project: &str,
        flag: &str,
        environment: &str,
    ) -> Result<Option<StoredConfig>> {
        let row = sqlx::query_as(
            "select config, version from flag_configs
             where project = ? and flag = ? and environment = ?",
        );
        let row = row.bind(project).bind(flag).bind(environment);
        Ok(row.fetch_optional(&mut *self.0).await?)
    }

    async fn save_config(
        &mut self,
        project: &str,
        flag: &str,
        environment: &str,
        config: &FlagConfig,
        updated_by: &str,
    ) -> Result<()> {
        sqlx::query(
            "insert into flag_configs (project, flag, environment, config, version, updated_by)
             values (?, ?, ?, ?, 1, ?) as new on duplicate key update
                 config = new.config, version = flag_configs.version + 1,
                 updated_at = now(6), updated_by = new.updated_by",
        )
        .bind(project)
        .bind(flag)
        .bind(environment)
        .bind(Json(config))
        .bind(updated_by)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn segment(&mut self, project: &str, key: &str) -> Result<Option<SegmentRecord>> {
        let row = sqlx::query_as(
            "select project, `key`, name, description, rule, version, updated_at
             from segments where project = ? and `key` = ?",
        );
        Ok(row.bind(project).bind(key).fetch_optional(&mut *self.0).await?)
    }

    async fn save_segment(&mut self, project: &str, segment: &Segment) -> Result<()> {
        sqlx::query(
            "insert into segments (project, `key`, name, description, rule)
             values (?, ?, ?, ?, ?) as new on duplicate key update
                 name = new.name, description = new.description, rule = new.rule,
                 version = segments.version + 1, updated_at = now(6)",
        )
        .bind(project)
        .bind(&segment.key)
        .bind(&segment.name)
        .bind(&segment.description)
        .bind(Json(&segment.rule))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn delete_segment(&mut self, project: &str, key: &str) -> Result<()> {
        let query = sqlx::query("delete from segments where project = ? and `key` = ?");
        query.bind(project).bind(key).execute(&mut *self.0).await?;
        Ok(())
    }
}

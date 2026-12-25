use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::Value;

use super::row::Json;
use super::statement::Text;
use super::{Session, name, sql};
use crate::db::{FlagRecord, Flags, Result, SegmentRecord, StoredConfig};
use crate::model::{FlagConfig, FlagUpdate, NewFlag, Segment};

// Whoever saves something has locked the project, so nobody else can add the same row
// between the two statements.

#[async_trait]
impl Flags for Session {
    async fn flag(&mut self, project: &str, key: &str) -> Result<Option<FlagRecord>> {
        let row = sql(
            "select project, [key], type as flag_type, kind, description, owner, tags, variants,
                 client_visible, archived, version, metadata, created_at, updated_at
             from flags where project = @P1 and [key] = @P2",
        );
        row.bind(project).bind(key).optional(&mut self.db).await
    }

    async fn variants(
        &mut self,
        project: &str,
        flag: &str,
    ) -> Result<Option<BTreeMap<String, Value>>> {
        let row = sql("select variants from flags where project = @P1 and [key] = @P2");
        let row: Option<Json<_>> = row.bind(project).bind(flag).optional(&mut self.db).await?;
        Ok(row.map(|variants| variants.0))
    }

    async fn insert_flag(&mut self, project: &str, flag: &NewFlag) -> Result<()> {
        sql("insert into flags (project, [key], type, kind, description, owner, tags, variants,
                 client_visible, metadata)
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9, @P10)")
        .bind(project)
        .bind(&flag.key)
        .bind(&name(flag.flag_type)?)
        .bind(&name(flag.kind)?)
        .bind(Text(&flag.description))
        .bind(Text(&flag.owner))
        .bind(Json(&flag.tags))
        .bind(Json(&flag.variants))
        .bind(flag.client_visible)
        .bind(Json(&flag.metadata))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn update_flag(&mut self, project: &str, key: &str, update: &FlagUpdate) -> Result<()> {
        let kind = update.kind.map(name).transpose()?;
        sql("update flags set
                 kind = coalesce(@P3, kind), description = coalesce(@P4, description),
                 owner = coalesce(@P5, owner), tags = coalesce(@P6, tags),
                 variants = coalesce(@P7, variants),
                 client_visible = coalesce(@P8, client_visible),
                 archived = coalesce(@P9, archived), metadata = coalesce(@P10, metadata),
                 version = version + 1, updated_at = sysutcdatetime()
             where project = @P1 and [key] = @P2")
        .bind(project)
        .bind(key)
        .bind(kind.as_deref())
        .bind(update.description.as_deref().map(Text))
        .bind(update.owner.as_deref().map(Text))
        .bind(update.tags.as_ref().map(Json))
        .bind(update.variants.as_ref().map(Json))
        .bind(update.client_visible)
        .bind(update.archived)
        .bind(update.metadata.as_ref().map(Json))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn delete_flag(&mut self, project: &str, key: &str) -> Result<()> {
        for query in [
            "insert into erasures (experiment)
             select id from experiments where project = @P1 and flag = @P2",
            "delete from experiments where project = @P1 and flag = @P2",
            "delete from flag_configs where project = @P1 and flag = @P2",
            "delete from flags where project = @P1 and [key] = @P2",
        ] {
            sql(query).bind(project).bind(key).run(&mut self.db).await?;
        }
        Ok(())
    }

    async fn config(
        &mut self,
        project: &str,
        flag: &str,
        environment: &str,
    ) -> Result<Option<StoredConfig>> {
        let row = sql("select config, version from flag_configs
             where project = @P1 and flag = @P2 and environment = @P3");
        row.bind(project).bind(flag).bind(environment).optional(&mut self.db).await
    }

    async fn save_config(
        &mut self,
        project: &str,
        flag: &str,
        environment: &str,
        config: &FlagConfig,
        updated_by: &str,
    ) -> Result<()> {
        self.keep_environment(environment).await?;
        for query in [
            "update flag_configs set config = @P4, version = version + 1,
                 updated_at = sysutcdatetime(), updated_by = @P5
             where project = @P1 and flag = @P2 and environment = @P3",
            "insert into flag_configs (project, flag, environment, config, version, updated_by)
             values (@P1, @P2, @P3, @P4, 1, @P5)",
        ] {
            let query = sql(query).bind(project).bind(flag).bind(environment);
            if query.bind(Json(config)).bind(Text(updated_by)).run(&mut self.db).await? > 0 {
                break;
            }
        }
        Ok(())
    }

    async fn segment(&mut self, project: &str, key: &str) -> Result<Option<SegmentRecord>> {
        let row = sql("select project, [key], name, description, [rule], version, updated_at
             from segments where project = @P1 and [key] = @P2");
        row.bind(project).bind(key).optional(&mut self.db).await
    }

    async fn save_segment(&mut self, project: &str, segment: &Segment) -> Result<()> {
        for query in [
            "update segments set name = @P3, description = @P4, [rule] = @P5,
                 version = version + 1, updated_at = sysutcdatetime()
             where project = @P1 and [key] = @P2",
            "insert into segments (project, [key], name, description, [rule])
             values (@P1, @P2, @P3, @P4, @P5)",
        ] {
            let query = sql(query).bind(project).bind(&segment.key).bind(Text(&segment.name));
            let query = query.bind(Text(&segment.description)).bind(Json(&segment.rule));
            if query.run(&mut self.db).await? > 0 {
                break;
            }
        }
        Ok(())
    }

    async fn delete_segment(&mut self, project: &str, key: &str) -> Result<()> {
        let query = sql("delete from segments where project = @P1 and [key] = @P2");
        query.bind(project).bind(key).run(&mut self.db).await?;
        Ok(())
    }
}

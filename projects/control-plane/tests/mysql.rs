//! What only installations with MySQL need.

mod database;

#[tokio::test]
async fn the_schema_works_on_servers_of_a_group() {
    if database::engine() != database::Engine::MySql {
        return;
    }
    let (_db, direct, _own) = database::create().await;
    // Replication in a group refuses changes in a table without a primary key.
    let without_key = "select table_name as name from information_schema.tables t
         where table_schema = database() and table_type = 'BASE TABLE' and not exists (
             select 1 from information_schema.table_constraints c
             where c.table_schema = t.table_schema and c.table_name = t.table_name
               and c.constraint_type = 'PRIMARY KEY')";
    assert!(direct.texts(without_key).await.is_empty());
    // A view with the rights of its author fails when that account is deleted.
    let of_author = "select table_name as name from information_schema.views
         where table_schema = database() and security_type <> 'INVOKER'";
    assert!(direct.texts(of_author).await.is_empty());
}

//! What only installations with PostgreSQL need.

use biatec_control_plane::auth::OPERATOR;
use biatec_control_plane::db::{NewRole, NewToken, NewUser};
use database::Direct;
use serde_json::Value;
use uuid::Uuid;

mod database;

/// These are the statements of version 0.1.2, which runs during an upgrade and after a
/// rollback. Other engines came later.
#[tokio::test]
async fn the_previous_version_sees_only_roles_of_the_operator() {
    if database::engine() != database::Engine::Postgres {
        return;
    }
    let (db, url, _own) = database::create_with_url().await;
    let person = Uuid::new_v4();
    let mut tx = db.begin().await.unwrap();
    let user = NewUser { id: person, username: "acme", display_name: "", password_hash: "x" };
    tx.insert_user(&user).await.unwrap();
    tx.insert_organization("acme", "Acme", false, person).await.unwrap();
    let role = NewRole {
        organization: "acme",
        user_id: Some(person),
        group_name: None,
        role: "admin",
        project: None,
        environment: None,
    };
    tx.insert_role(&role).await.unwrap();
    let token = NewToken {
        id: Uuid::new_v4(),
        organization: "acme",
        name: "ci",
        hash: b"x",
        hint: "x",
        role: "admin",
        project: None,
        environment: None,
        created_by: "acme",
        owner: Some("user:acme"),
        expires_in_days: None,
        permissions: None,
    };
    tx.insert_token(&token).await.unwrap();
    tx.commit().await.unwrap();

    let old = database::postgres::Postgres(sqlx::PgPool::connect(&url).await.unwrap());
    let grants = "select count(*) from role_bindings b, users u where u.username = 'acme'
        and (b.user_id = u.id or (u.provider <> 'local' and b.group_name = any(u.groups)))";
    assert_eq!(old.number(grants).await, 0);
    assert_eq!(old.number("select count(*) from api_tokens").await, 0);
    // It can still work for the operator.
    for _ in 0..2 {
        let role = "insert into role_bindings (group_name, role) values ('admins', 'admin')
             on conflict do nothing";
        old.run(role).await.unwrap();
    }
    let row: Value = sqlx::query_scalar(
        "insert into role_bindings as b (user_id, group_name, role, project, environment)
         values ($1, $2, $3, $4, $5) returning to_jsonb(b)",
    )
    .bind(None::<Uuid>)
    .bind("viewers")
    .bind("viewer")
    .bind(None::<String>)
    .bind(None::<String>)
    .fetch_one(&old.0)
    .await
    .unwrap();
    assert!(row["id"].is_string() && row["created_at"].is_string(), "{row}");
    old.run(
        "insert into api_tokens (name, hash, hint, role, project, environment, created_by,
             expires_at)
         values ('old', 'y', 'x', 'viewer', null, null, 'x', now() + make_interval(days => 1))",
    )
    .await
    .unwrap();
    let mut tx = db.begin().await.unwrap();
    assert_eq!(tx.count_administrators(OPERATOR).await.unwrap(), 1);
    assert_eq!(db.tokens(OPERATOR).await.unwrap().len(), 1);
    // It cannot remove what it does not see.
    old.run("delete from role_bindings").await.unwrap();
    assert_eq!(old.number("select count(*) from organization_roles").await, 1);
}

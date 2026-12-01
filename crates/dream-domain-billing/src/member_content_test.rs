use std::sync::Arc;

use dream_core_db::DbPool;

use super::*;
use crate::service::ManualBillingProvider;

/// A company with an administrator, two members, a project-group admin, and the
/// knowledge table one-devops owns.
async fn service() -> (BillingService, sqlx::SqlitePool) {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    crate::migrate::tests::one_enterprise_tables(&pool).await;
    crate::migrate::run_one_billing_migrations(&DbPool::Sqlite(pool.clone()))
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES
           ('boss', 'ent', 'admin', 0, 0), ('ann', 'ent', 'member', 0, 0), ('bob', 'ent', 'member', 0, 0),
           ('lead', 'ent', 'member', 0, 0), ('stranger', 'other', 'admin', 0, 0);
         INSERT INTO one_user_org (user_id, tenant_id, role) VALUES
           ('lead', 'team-a', 'system_admin'), ('ann', 'team-a', 'member'), ('bob', 'team-b', 'member');
         CREATE TABLE one_audit_logs (id TEXT PRIMARY KEY, tenant_id TEXT, user_id TEXT, username TEXT, action TEXT,
           resource TEXT, latency_ms INTEGER, result TEXT, created_at INTEGER);",
    )
    .execute(&pool)
    .await
    .unwrap();
    let svc = BillingService::new(DbPool::Sqlite(pool.clone()), Arc::new(ManualBillingProvider));
    (svc, pool)
}

fn item(kind: &str, source_id: &str, title: &str, content: &str) -> MemberItemInput {
    MemberItemInput {
        kind: kind.into(),
        source_id: source_id.into(),
        title: title.into(),
        group_name: "notes".into(),
        content: content.into(),
        content_hash: format!("h{}", content.len()),
        updated_at: 1_000,
    }
}

fn upload(device: &str, items: Vec<MemberItemInput>) -> MemberContentSync {
    MemberContentSync {
        device_id: device.into(),
        upsert: items,
        remove: Vec::new(),
    }
}

fn query(kind: &str) -> MemberContentQuery {
    MemberContentQuery {
        kind: kind.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_device_mirrors_its_items_without_touching_another_device() {
    let (svc, _pool) = service().await;
    let first = upload(
        "laptop",
        vec![
            item("knowledge", "k1", "Plan", "v1"),
            item("memory", "m1", "Prefers", "tea"),
        ],
    );
    assert_eq!(svc.sync_member_content("ann", &first).await.unwrap().stored, 2);
    svc.sync_member_content("ann", &upload("desktop", vec![item("knowledge", "k1", "Other", "x")]))
        .await
        .unwrap();

    // The same item again replaces its text instead of adding a row.
    svc.sync_member_content(
        "ann",
        &upload("laptop", vec![item("knowledge", "k1", "Plan", "v2 longer")]),
    )
    .await
    .unwrap();
    let state = svc.member_content_state("ann", "laptop").await.unwrap();
    assert!(state.member);
    assert_eq!(state.items.len(), 2);
    assert!(
        state
            .items
            .iter()
            .any(|i| i.source_id == "k1" && i.content_hash == "h9")
    );

    let removal = MemberContentSync {
        device_id: "laptop".into(),
        upsert: Vec::new(),
        remove: vec![MemberItemKey {
            kind: "knowledge".into(),
            source_id: "k1".into(),
        }],
    };
    assert_eq!(svc.sync_member_content("ann", &removal).await.unwrap().removed, 1);
    let listed = svc.list_member_content("boss", &query("knowledge")).await.unwrap();
    assert_eq!(listed.total, 1);
    assert_eq!(listed.items[0].title, "Other");
}

#[tokio::test]
async fn unusable_items_are_skipped_and_non_members_keep_nothing() {
    let (svc, _pool) = service().await;
    let too_long = "x".repeat(MAX_CONTENT_BYTES + 1);
    let result = svc
        .sync_member_content(
            "ann",
            &upload(
                "laptop",
                vec![
                    item("knowledge", "big", "Big", &too_long),
                    item("secrets", "s", "Nope", "x"),
                    item("memory", "", "No id", "x"),
                    item("memory", "ok", "Fine", "x"),
                ],
            ),
        )
        .await
        .unwrap();
    assert_eq!((result.stored, result.skipped), (1, 3));

    let outsider = svc
        .sync_member_content("home-user", &upload("pc", vec![item("memory", "m", "t", "c")]))
        .await
        .unwrap();
    assert_eq!(outsider.stored, 0);
    assert!(!svc.member_content_state("home-user", "pc").await.unwrap().member);
    assert!(matches!(
        svc.sync_member_content("ann", &upload("", Vec::new())).await,
        Err(BillingError::BadRequest(_))
    ));
}

#[tokio::test]
async fn administrators_read_within_their_scope_and_each_read_is_recorded() {
    let (svc, pool) = service().await;
    for (user, text) in [("ann", "alpha 100% done"), ("bob", "beta")] {
        svc.sync_member_content(user, &upload("pc", vec![item("memory", "m", user, text)]))
            .await
            .unwrap();
    }
    assert!(matches!(
        svc.list_member_content("ann", &query("memory")).await,
        Err(BillingError::Forbidden(_))
    ));
    let company = svc.list_member_content("boss", &query("memory")).await.unwrap();
    assert_eq!(company.total, 2);
    let group = svc.list_member_content("lead", &query("memory")).await.unwrap();
    assert_eq!(group.total, 1);
    assert_eq!(group.items[0].user_id, "ann");
    assert_eq!(
        svc.list_member_content("stranger", &query("memory"))
            .await
            .unwrap()
            .total,
        0
    );

    // The search text is matched literally.
    let mut found = query("memory");
    found.q = Some("100%".into());
    assert_eq!(svc.list_member_content("boss", &found).await.unwrap().total, 1);
    found.q = Some("1_0".into());
    assert_eq!(svc.list_member_content("boss", &found).await.unwrap().total, 0);

    let bobs = company.items.iter().find(|row| row.user_id == "bob").unwrap();
    assert!(svc.read_member_content("lead", "device", &bobs.id).await.is_err());
    assert!(svc.read_member_content("stranger", "device", &bobs.id).await.is_err());
    let read = svc.read_member_content("boss", "device", &bobs.id).await.unwrap();
    assert_eq!(read.content, "beta");
    let audited: Vec<(String, String)> =
        sqlx::query_as("SELECT user_id, resource FROM one_audit_logs WHERE action = 'billing.member_content.read'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(audited, vec![("boss".to_owned(), bobs.id.clone())]);
}

#[tokio::test]
async fn personal_documents_kept_on_the_server_are_listed_beside_the_mirror() {
    let (svc, pool) = service().await;
    // Without a knowledge base the listing still answers.
    assert_eq!(
        svc.list_member_content("boss", &query("knowledge"))
            .await
            .unwrap()
            .total,
        0
    );
    sqlx::raw_sql(
        "CREATE TABLE one_rag_documents (id TEXT PRIMARY KEY, title TEXT NOT NULL, content TEXT, scope TEXT,
           created_by TEXT, created_at INTEGER, updated_at INTEGER DEFAULT 0);
         INSERT INTO one_rag_documents VALUES
           ('d1', 'Ann draft', 'on server', 'personal', 'ann', 5000, 0),
           ('d2', 'Company handbook', 'shared', 'org', 'boss', 1, 1),
           ('d3', 'Other company', 'x', 'personal', 'stranger', 1, 1);",
    )
    .execute(&pool)
    .await
    .unwrap();
    svc.sync_member_content("bob", &upload("pc", vec![item("knowledge", "k", "Bob local", "text")]))
        .await
        .unwrap();

    let listed = svc.list_member_content("boss", &query("knowledge")).await.unwrap();
    let titles: Vec<&str> = listed.items.iter().map(|row| row.title.as_str()).collect();
    assert_eq!(listed.total, 2);
    assert_eq!(titles, vec!["Ann draft", "Bob local"]);
    assert_eq!(listed.items[0].origin, "server");
    assert_eq!(
        svc.read_member_content("boss", "server", "d1").await.unwrap().content,
        "on server"
    );
    // Only personal documents are readable through this door.
    assert!(svc.read_member_content("boss", "server", "d2").await.is_err());
    assert!(svc.read_member_content("boss", "server", "d3").await.is_err());
    // Memory never mixes in documents.
    assert_eq!(
        svc.list_member_content("boss", &query("memory")).await.unwrap().total,
        0
    );
}

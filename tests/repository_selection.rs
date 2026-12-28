#![allow(clippy::too_many_lines)]

use chrono::Utc;
use pr_horizon::domain::{RateBudgetView, RepoPermission, UpdateScopeRequest};
use pr_horizon::storage::{self, DiscoveredRepoInput, EncryptedCredentialRecord};
use sqlx::SqlitePool;
use tempfile::TempDir;

async fn db() -> (TempDir, SqlitePool) {
    let dir = tempfile::tempdir().unwrap();
    let pool = storage::init_pool(&format!("sqlite://{}", dir.path().join("db").display()))
        .await
        .unwrap();
    (dir, pool)
}

fn credentials() -> EncryptedCredentialRecord {
    EncryptedCredentialRecord {
        auth_mode: "pat".into(),
        nonce_b64: "synthetic".into(),
        ciphertext_b64: "synthetic".into(),
        access_expires_at: None,
        refresh_expires_at: None,
        updated_at: Utc::now(),
        generation: 0,
    }
}

fn budget() -> RateBudgetView {
    RateBudgetView {
        rest_remaining: Some(12),
        rest_limit: None,
        rest_reset_at: None,
        graphql_remaining: None,
        graphql_limit: None,
        graphql_cost_last: None,
        graphql_reset_at: None,
        backoff_until: None,
        updated_at: Utc::now(),
    }
}

async fn connect(pool: &SqlitePool, account: &str, viewer: &str) -> i64 {
    storage::connect_github_account(
        pool,
        account,
        viewer,
        "octo",
        None,
        None,
        &credentials(),
        &budget(),
        false,
        Utc::now(),
    )
    .await
    .unwrap()
}

fn repo(id: &str, permission: RepoPermission) -> DiscoveredRepoInput {
    DiscoveredRepoInput {
        id: id.into(),
        owner: "octo".into(),
        name: id.into(),
        full_name: format!("octo/{id}"),
        owner_type: "user".into(),
        visibility: "public".into(),
        is_archived: false,
        is_fork: false,
        permission,
        permission_evidence: "synthetic".into(),
        default_branch: Some("main".into()),
    }
}

async fn discover(pool: &SqlitePool, repos: &[DiscoveredRepoInput]) {
    storage::upsert_discovered_repos(pool, "a", "octo", repos, false, Utc::now())
        .await
        .unwrap();
}

async fn add_pr(pool: &SqlitePool, id: &str, repo: &str) {
    sqlx::query("INSERT INTO pull_requests (account_id, id, base_repo_id, number, author_id, author_login, title, state, head_ref, base_ref, created_at, updated_at, synced_at) VALUES ('a', ?1, ?2, 1, 'user', 'octo', 'test', 'open', 'branch', 'main', ?3, ?3, ?3)")
        .bind(id).bind(repo).bind(Utc::now()).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO pr_roles (account_id, pr_id, role) VALUES ('a', ?1, 'authored')")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO local_preferences (account_id, pr_id, pinned) VALUES ('a', ?1, 1)")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn selection_is_atomic_fenced_and_preserves_only_selected_data() {
    let (_dir, pool) = db().await;
    let generation = connect(&pool, "a", "viewer").await;
    assert_eq!(
        storage::repository_mode(&pool, "a", generation)
            .await
            .unwrap()
            .as_deref(),
        Some("pending")
    );
    let repos = [
        repo("first", RepoPermission::Admin),
        repo("second", RepoPermission::Read),
        repo("unknown", RepoPermission::Unknown),
    ];
    discover(&pool, &repos).await;
    assert!(
        storage::list_scopes(&pool, "a")
            .await
            .unwrap()
            .iter()
            .all(|scope| !scope.included)
    );
    add_pr(&pool, "first-pr", "first").await;
    add_pr(&pool, "second-pr", "second").await;
    storage::put_etag(&pool, "a", "repos", "synthetic", Utc::now())
        .await
        .unwrap();
    for (mode, ids) in [
        ("selected", vec![]),
        ("selected", vec!["missing".into()]),
        ("selected", vec!["unknown".into()]),
        ("selected", vec!["first".into(), "first".into()]),
        ("automatic", vec!["first".into()]),
        ("pending", vec![]),
    ] {
        assert!(
            !storage::select_repositories(&pool, "a", generation, mode, &ids)
                .await
                .unwrap()
        );
    }
    assert!(
        !storage::select_repositories(&pool, "a", generation + 1, "selected", &["first".into()])
            .await
            .unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pull_requests WHERE account_id = 'a'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    assert!(
        storage::select_repositories(&pool, "a", generation, "selected", &["first".into()])
            .await
            .unwrap()
    );
    assert_eq!(
        storage::repository_mode(&pool, "a", generation)
            .await
            .unwrap(),
        None
    );
    let next = generation + 1;
    assert_eq!(
        storage::repository_mode(&pool, "a", next)
            .await
            .unwrap()
            .as_deref(),
        Some("selected")
    );
    assert_eq!(
        storage::load_encrypted_credentials(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .generation,
        next
    );
    assert!(
        storage::get_etag(&pool, "a", "repos")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT rest_remaining FROM rate_budgets WHERE account_id = 'a'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        12
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT id FROM pull_requests WHERE account_id = 'a'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "first-pr"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT pr_id FROM local_preferences WHERE account_id = 'a' AND pr_id IS NOT NULL"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        "first-pr"
    );
    assert!(
        !storage::update_scope(
            &pool,
            "a",
            "first",
            &UpdateScopeRequest {
                included: Some(false),
                write_opt_in: None,
                clear_override: false
            }
        )
        .await
        .unwrap()
    );
    discover(
        &pool,
        &[
            repo("first", RepoPermission::Unknown),
            repo("second", RepoPermission::Admin),
            repo("new", RepoPermission::Admin),
        ],
    )
    .await;
    let scopes = storage::list_scopes(&pool, "a").await.unwrap();
    assert!(scopes.iter().all(|scope| !scope.included));
    assert_eq!(
        scopes
            .iter()
            .find(|scope| scope.repo_id == "first")
            .unwrap()
            .manual_override,
        Some(true)
    );
    assert_eq!(
        storage::get_me(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .authored_open,
        0
    );
    let list = storage::list_prs(
        &pool,
        "a",
        &pr_horizon::domain::PrQueryParams::default(),
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(list.items.is_empty());
    assert!(
        storage::get_pr_detail(
            &pool,
            "a",
            "first-pr",
            pr_horizon::domain::RoleKind::Authored,
            Utc::now()
        )
        .await
        .unwrap()
        .is_none()
    );

    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pull_requests WHERE account_id = 'a'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    discover(&pool, &[repo("first", RepoPermission::Admin)]).await;
    assert_eq!(
        storage::get_me(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .authored_open,
        1
    );
    let reconnect = connect(&pool, "a", "viewer").await;
    assert_eq!(
        storage::repository_mode(&pool, "a", reconnect)
            .await
            .unwrap()
            .as_deref(),
        Some("selected")
    );
    assert_eq!(
        storage::list_scopes(&pool, "a")
            .await
            .unwrap()
            .iter()
            .filter(|s| s.included)
            .count(),
        1
    );
    let changed = connect(&pool, "a", "other").await;
    assert_eq!(
        storage::repository_mode(&pool, "a", changed)
            .await
            .unwrap()
            .as_deref(),
        Some("pending")
    );
    assert!(storage::list_scopes(&pool, "a").await.unwrap().is_empty());
}

#[tokio::test]
async fn pending_can_choose_automatic_and_requires_credentials() {
    let (_dir, pool) = db().await;
    let generation = connect(&pool, "a", "viewer").await;
    discover(&pool, &[repo("first", RepoPermission::Read)]).await;
    assert!(
        storage::select_repositories(&pool, "a", generation, "automatic", &[])
            .await
            .unwrap()
    );
    assert!(storage::list_scopes(&pool, "a").await.unwrap()[0].included);
    assert!(
        !storage::select_repositories(&pool, "a", generation + 1, "selected", &["first".into()])
            .await
            .unwrap()
    );
    let generation = connect(&pool, "b", "viewer").await;
    storage::delete_encrypted_credentials(&pool, "b")
        .await
        .unwrap();
    assert!(
        !storage::select_repositories(&pool, "b", generation, "automatic", &[])
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn selected_ids_survive_two_misses_and_restore_only_the_same_repo() {
    let (_dir, pool) = db().await;
    let generation = connect(&pool, "a", "viewer").await;
    let first = repo("first", RepoPermission::Admin);
    let second = repo("second", RepoPermission::Admin);
    discover(&pool, &[first.clone(), second.clone()]).await;
    assert!(
        storage::select_repositories(
            &pool,
            "a",
            generation,
            "selected",
            &["first".into(), "second".into()]
        )
        .await
        .unwrap()
    );
    let generation = generation + 1;
    add_pr(&pool, "second-pr", "second").await;
    let newly_discovered = repo("new", RepoPermission::Admin);
    let write = |repos: Vec<DiscoveredRepoInput>| {
        let pool = pool.clone();
        async move {
            storage::upsert_discovered_repos_guarded(
                &pool,
                "a",
                generation,
                "octo",
                &repos,
                true,
                "repos",
                Some("synthetic"),
                Utc::now(),
            )
            .await
            .unwrap()
            .unwrap()
        }
    };
    assert_eq!(
        write(vec![first.clone(), newly_discovered.clone()]).await,
        0
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT missing_discovery_count FROM repositories WHERE account_id = 'a' AND id = 'second'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
    let scopes = storage::list_scopes(&pool, "a").await.unwrap();
    assert!(
        !scopes
            .iter()
            .find(|r| r.repo_id == "second")
            .unwrap()
            .included
    );
    assert_eq!(
        scopes
            .iter()
            .find(|r| r.repo_id == "second")
            .unwrap()
            .manual_override,
        Some(true)
    );
    assert!(!scopes.iter().find(|r| r.repo_id == "new").unwrap().included);
    assert!(
        storage::get_etag(&pool, "a", "repos")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        write(vec![first.clone(), newly_discovered.clone()]).await,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM repositories WHERE account_id = 'a' AND id = 'second'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM selected_repositories WHERE account_id = 'a'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pull_requests WHERE account_id = 'a' AND id = 'second-pr'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    // Retention: the picker resends the authoritative list, so an ID the list no
    // longer shows survives a save that keeps it.
    assert!(
        storage::select_repositories(
            &pool,
            "a",
            generation,
            "selected",
            &["first".into(), "second".into()]
        )
        .await
        .unwrap()
    );
    let generation = generation + 1;
    assert_eq!(
        storage::list_selected_repository_ids(&pool, "a")
            .await
            .unwrap(),
        vec!["first".to_string(), "second".to_string()]
    );
    let mut renamed = second.clone();
    renamed.name = "renamed".into();
    renamed.full_name = "octo/renamed".into();
    storage::upsert_discovered_repos_guarded(
        &pool,
        "a",
        generation,
        "octo",
        &[first, renamed, newly_discovered],
        true,
        "repos",
        None,
        Utc::now(),
    )
    .await
    .unwrap();
    let scopes = storage::list_scopes(&pool, "a").await.unwrap();
    let restored = scopes.iter().find(|r| r.repo_id == "second").unwrap();
    assert!(restored.included);
    assert_eq!(restored.manual_override, Some(true));
    assert_eq!(restored.full_name, "octo/renamed");
    assert!(!scopes.iter().find(|r| r.repo_id == "new").unwrap().included);
    discover(&pool, &[repo("second", RepoPermission::Unknown)]).await;
    assert!(
        storage::select_repositories(
            &pool,
            "a",
            generation,
            "selected",
            &["first".into(), "second".into()]
        )
        .await
        .unwrap()
    );
    let restored = storage::list_scopes(&pool, "a")
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.repo_id == "second")
        .unwrap();
    assert!(!restored.included);
    assert_eq!(restored.manual_override, Some(true));
    sqlx::query("DELETE FROM repositories WHERE account_id = 'a' AND id = 'second'")
        .execute(&pool)
        .await
        .unwrap();
    let generation = generation + 1;
    assert_eq!(
        storage::list_selected_repository_ids(&pool, "a")
            .await
            .unwrap(),
        ["first", "second"]
    );
    assert_eq!(
        storage::list_selected_repository_ids(&pool, "b")
            .await
            .unwrap(),
        Vec::<String>::new()
    );
    assert!(
        storage::select_repositories(&pool, "a", generation, "selected", &["first".into()])
            .await
            .unwrap()
    );
    assert_eq!(
        storage::list_selected_repository_ids(&pool, "a")
            .await
            .unwrap(),
        ["first"]
    );
    assert!(
        !storage::select_repositories(
            &pool,
            "a",
            generation + 1,
            "selected",
            &["first".into(), "second".into()]
        )
        .await
        .unwrap()
    );
    let changed = connect(&pool, "a", "other").await;
    assert_eq!(
        storage::repository_mode(&pool, "a", changed)
            .await
            .unwrap()
            .as_deref(),
        Some("pending")
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM selected_repositories WHERE account_id = 'a'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
}

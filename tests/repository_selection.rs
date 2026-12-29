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
async fn selection_is_atomic_fenced_and_hides_unselected_data() {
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
    for sql in [
        "SELECT count(*) FROM pull_requests WHERE account_id = 'a'",
        "SELECT count(*) FROM local_preferences WHERE account_id = 'a' AND pinned=1",
    ] {
        let count = sqlx::query_scalar::<_, i64>(sql)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 2);
    }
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
        2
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
        storage::select_repositories(&pool, "a", generation + 1, "selected", &["first".into()])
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

#[tokio::test]
async fn mode_round_trip_preserves_pins_and_manual_overrides() {
    let (_dir, pool) = db().await;
    let generation = connect(&pool, "a", "viewer").await;
    let repos = [
        repo("alpha", RepoPermission::Admin),
        repo("beta", RepoPermission::Write),
        repo("gamma", RepoPermission::Read),
    ];
    discover(&pool, &repos).await;
    add_pr(&pool, "alpha-pr", "alpha").await;
    add_pr(&pool, "beta-pr", "beta").await;
    add_pr(&pool, "gamma-pr", "gamma").await;

    // pending -> automatic
    assert!(
        storage::select_repositories(&pool, "a", generation, "automatic", &[])
            .await
            .unwrap()
    );
    let generation = generation + 1;

    // Set manual override during automatic: exclude beta
    assert!(
        storage::update_scope(
            &pool,
            "a",
            "beta",
            &UpdateScopeRequest {
                included: Some(false),
                write_opt_in: Some(true),
                clear_override: false,
            }
        )
        .await
        .unwrap()
    );

    // automatic -> selected (only alpha)
    assert!(
        storage::select_repositories(&pool, "a", generation, "selected", &["alpha".into()])
            .await
            .unwrap()
    );
    let generation = generation + 1;

    discover(&pool, &repos).await;
    assert_eq!(
        storage::get_me(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .authored_open,
        1
    );
    // Pins survive mode switch
    let pinned: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM local_preferences WHERE account_id = 'a' AND pinned = 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pinned, 3);

    // All PRs still exist (no deletion on switching)
    let pr_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pull_requests WHERE account_id = 'a'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pr_count, 3);

    // selected -> automatic (round-trip)
    assert!(
        storage::select_repositories(&pool, "a", generation, "automatic", &[])
            .await
            .unwrap()
    );
    let generation = generation + 1;

    // Manual override for beta restored from automatic_override
    let scopes = storage::list_scopes(&pool, "a").await.unwrap();
    let beta = scopes.iter().find(|s| s.repo_id == "beta").unwrap();
    assert!(!beta.included);
    assert!(beta.write_opt_in);
    assert_eq!(beta.manual_override, Some(false));

    // Alpha is included (Admin, no manual override)
    let alpha = scopes.iter().find(|s| s.repo_id == "alpha").unwrap();
    assert!(alpha.included);

    // Stale generation rejected
    assert!(
        !storage::select_repositories(&pool, "a", generation - 2, "automatic", &[])
            .await
            .unwrap()
    );

    // Remembered selected IDs preserved during automatic
    let selected = storage::list_selected_repository_ids(&pool, "a")
        .await
        .unwrap();
    assert_eq!(selected, ["alpha"]);

    assert_eq!(
        storage::get_me(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .authored_open,
        3
    );
    assert!(
        storage::select_repositories(&pool, "a", generation, "selected", &selected)
            .await
            .unwrap()
    );
    assert_eq!(
        storage::get_me(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .authored_open,
        1
    );
}

#[tokio::test]
async fn returning_to_automatic_does_not_restore_access_to_missing_private_data() {
    let (_dir, pool) = db().await;
    let generation = connect(&pool, "a", "viewer").await;
    let mut private = repo("private", RepoPermission::Admin);
    private.visibility = "private".into();
    discover(&pool, std::slice::from_ref(&private)).await;
    assert!(
        storage::select_repositories(&pool, "a", generation, "selected", &["private".into()])
            .await
            .unwrap()
    );
    add_pr(&pool, "hidden", "private").await;
    storage::upsert_discovered_repos_guarded(
        &pool,
        "a",
        generation + 1,
        "octo",
        &[],
        true,
        "repos",
        None,
        Utc::now(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        storage::select_repositories(&pool, "a", generation + 1, "automatic", &[])
            .await
            .unwrap()
    );
    assert_eq!(
        storage::get_me(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .authored_open,
        0
    );
    assert!(
        storage::get_pr_detail(
            &pool,
            "a",
            "hidden",
            pr_horizon::domain::RoleKind::Authored,
            Utc::now()
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(!storage::set_pin(&pool, "a", "hidden", false).await.unwrap());
    discover(&pool, &[private]).await;
    assert_eq!(
        storage::get_me(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .authored_open,
        1
    );
}

#[tokio::test]
async fn issue_preferences_survive_hidden_scope_and_wake_on_a_new_snapshot() {
    use pr_horizon::issues::{IssueAction, IssueInput, IssueRecord};
    use pr_horizon::storage::{
        act_on_issue, issue_detail, save_issues_guarded, select_repositories,
    };
    let (_dir, pool) = db().await;
    let generation = connect(&pool, "a", "viewer").await;
    let first = repo("first", RepoPermission::Admin);
    let second = repo("second", RepoPermission::Admin);
    discover(&pool, &[first.clone(), second]).await;
    let now = Utc::now();
    let mut snap = IssueInput {
        repo: first,
        issue: IssueRecord {
            id: "v".into(),
            number: 1,
            title: "Initial".into(),
            state: "open".into(),
            reason: None,
            author: None,
            authored: true,
            labels: vec![],
            assignees: vec![],
            milestone: None,
            created_at: now,
            updated_at: now,
            closed_at: None,
            comments_count: 0,
            description: String::new(),
            comments: vec![],
            locked: false,
        },
    };
    assert!(
        select_repositories(&pool, "a", generation, "automatic", &[])
            .await
            .unwrap()
    );
    let g = generation + 1;
    assert!(
        !save_issues_guarded(&pool, "a", generation, std::slice::from_ref(&snap), &[])
            .await
            .unwrap()
    );
    assert!(
        save_issues_guarded(&pool, "a", g, std::slice::from_ref(&snap), &[])
            .await
            .unwrap()
    );
    let it = issue_detail(&pool, "a", "v", now).await.unwrap().unwrap();
    // pin & snooze
    assert!(
        act_on_issue(
            &pool,
            "a",
            "v",
            &IssueAction {
                version: it.version,
                action: "pin".into()
            },
            now
        )
        .await
        .unwrap()
    );
    let it2 = issue_detail(&pool, "a", "v", now).await.unwrap().unwrap();
    assert!(it2.pinned && it2.version > it.version);
    assert!(
        act_on_issue(
            &pool,
            "a",
            "v",
            &IssueAction {
                version: it2.version,
                action: "day".into()
            },
            now
        )
        .await
        .unwrap()
    );
    let it3 = issue_detail(&pool, "a", "v", now).await.unwrap().unwrap();
    assert!(it3.pinned && it3.snoozed_until.is_some());

    assert!(
        select_repositories(&pool, "a", g, "selected", &["second".into()])
            .await
            .unwrap()
    );
    assert!(issue_detail(&pool, "a", "v", now).await.unwrap().is_none());
    assert!(
        !act_on_issue(
            &pool,
            "a",
            "v",
            &IssueAction {
                version: it3.version,
                action: "unpin".into()
            },
            now
        )
        .await
        .unwrap()
    );
    assert!(
        select_repositories(&pool, "a", g + 1, "automatic", &[])
            .await
            .unwrap()
    );
    assert!(
        save_issues_guarded(&pool, "a", g + 2, std::slice::from_ref(&snap), &[])
            .await
            .unwrap()
    );
    let restored = issue_detail(&pool, "a", "v", now).await.unwrap().unwrap();
    assert!(restored.pinned && restored.snoozed_until.is_some());
    assert_eq!(restored.version, it3.version);
    let original = snap.clone();
    snap.issue.updated_at = now + chrono::Duration::hours(2);
    assert!(
        save_issues_guarded(&pool, "a", g + 2, &[snap], &[])
            .await
            .unwrap()
    );
    assert!(
        save_issues_guarded(&pool, "a", g + 2, &[original], &[])
            .await
            .unwrap()
    );
    let updated = issue_detail(&pool, "a", "v", now).await.unwrap().unwrap();
    assert_eq!(updated.version, restored.version + 1);
    assert!(updated.pinned && updated.unread && updated.snoozed_until.is_none());
}

#[tokio::test]
async fn public_authored_work_recovers_after_an_empty_discovery() {
    let (_dir, pool) = db().await;
    let generation = connect(&pool, "a", "viewer").await;
    assert!(
        storage::select_repositories(&pool, "a", generation, "automatic", &[])
            .await
            .unwrap()
    );
    let public = repo("external", RepoPermission::Unknown);
    let mut private = repo("hidden", RepoPermission::Unknown);
    private.visibility = "private".into();
    for r in [&public, &private] {
        storage::ensure_repo_placeholder_for_authored_pr(&pool, "a", r, Utc::now())
            .await
            .unwrap();
    }
    storage::upsert_discovered_repos(&pool, "a", "octo", &[], true, Utc::now())
        .await
        .unwrap();
    for r in [&public, &private] {
        storage::ensure_repo_placeholder_for_authored_pr(&pool, "a", r, Utc::now())
            .await
            .unwrap();
        add_pr(&pool, &r.id, &r.id).await;
    }
    assert_eq!(
        storage::get_me(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .authored_open,
        1
    );
    assert!(
        storage::set_pin(&pool, "a", "external", false)
            .await
            .unwrap()
    );
    assert!(!storage::set_pin(&pool, "a", "hidden", false).await.unwrap());
}

#[tokio::test]
async fn update_scope_expansion_invalidates_coverage_and_rotates_generation() {
    let (_dir, pool) = db().await;
    let generation = connect(&pool, "a", "viewer").await;

    let repos = [repo("gamma", RepoPermission::Read)];
    discover(&pool, &repos).await;

    assert!(
        storage::select_repositories(&pool, "a", generation, "automatic", &[])
            .await
            .unwrap()
    );
    let generation = generation + 1;

    let request = |included| UpdateScopeRequest {
        included: Some(included),
        write_opt_in: None,
        clear_override: false,
    };
    assert!(
        storage::update_scope(&pool, "a", "gamma", &request(false))
            .await
            .unwrap()
    );
    sqlx::query(
        "UPDATE accounts SET coverage_complete = 1, issues_complete = 1,
         last_sync_at = '2026-01-01T00:00:00Z' WHERE id = 'a'",
    )
    .execute(&pool)
    .await
    .unwrap();

    let status = || {
        sqlx::query_as::<_, (bool, bool, Option<String>, i64)>(
            "SELECT coverage_complete, issues_complete, last_sync_at, connection_generation
         FROM accounts WHERE id = 'a'",
        )
        .fetch_one(&pool)
    };

    assert!(
        storage::update_scope(&pool, "a", "gamma", &request(false))
            .await
            .unwrap()
    );
    let (coverage, issues, last_sync, conn_gen) = status().await.unwrap();
    assert!(coverage && issues && last_sync.is_some());
    assert_eq!(conn_gen, generation);

    assert!(
        storage::update_scope(&pool, "a", "gamma", &request(true))
            .await
            .unwrap()
    );
    let generation = generation + 1;
    let (coverage, issues, last_sync, conn_gen) = status().await.unwrap();
    assert!(!coverage && !issues && last_sync.is_none());
    assert_eq!(conn_gen, generation);
    assert_eq!(
        storage::load_encrypted_credentials(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .generation,
        generation
    );

    // Stale generation rejected, fresh one accepted.
    assert!(
        !storage::set_issues_complete(&pool, "a", generation - 1, true)
            .await
            .unwrap()
    );
    assert!(
        storage::set_issues_complete(&pool, "a", generation, true)
            .await
            .unwrap()
    );
}

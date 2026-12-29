use chrono::{DateTime, Duration, Utc};
use pr_horizon::{
    demo,
    issues::{IssueAction, IssuePage, IssueQuery},
    storage,
};
use sqlx::sqlite::SqlitePool;

const A: &str = "a";
const B: &str = "b";

async fn setup() -> (SqlitePool, DateTime<Utc>) {
    let pool = storage::init_pool("sqlite::memory:").await.unwrap();
    let now = Utc::now();
    demo::seed_demo_data(&pool, A, None, now).await.unwrap();

    (pool, now)
}

async fn list(pool: &SqlitePool, acc: &str, q: IssueQuery, now: DateTime<Utc>) -> IssuePage {
    storage::list_issues(pool, acc, &q, now).await.unwrap()
}

fn q(state: Option<&str>, view: Option<&str>) -> IssueQuery {
    IssueQuery {
        state: state.map(str::to_string),
        view: view.map(str::to_string),
        limit: Some(100),
        ..Default::default()
    }
}

#[tokio::test]
async fn open_page_and_totals() {
    let (pool, now) = setup().await;
    let p = list(&pool, A, q(Some("all"), None), now).await;
    assert!(p.complete && p.total > 0 && p.counts.closed > 0);
    assert_eq!(p.total, p.items.len());
    assert!(!p.repos.is_empty() && !p.labels.is_empty());
    let c = &p.counts;
    assert_eq!(c.pinned, p.items.iter().filter(|i| i.pinned).count());
    assert_eq!(c.unread, p.items.iter().filter(|i| i.unread).count());
    assert_eq!(c.assigned, p.items.iter().filter(|i| i.assigned).count());
    assert_eq!(c.stale, p.items.iter().filter(|i| i.stale).count());
    assert_eq!(
        c.snoozed,
        p.items.iter().filter(|i| i.snoozed_until.is_some()).count()
    );
    assert_eq!(c.open, p.maintainer_open);
    // both roles present
    assert!(
        !list(&pool, A, q(None, Some("maintainer")), now)
            .await
            .items
            .is_empty()
    );
    assert!(
        !list(&pool, A, q(None, Some("mine")), now)
            .await
            .items
            .is_empty()
    );
}

#[tokio::test]
async fn list_strips_body_detail_keeps_it() {
    let (pool, now) = setup().await;
    let p = list(&pool, A, q(None, None), now).await;
    let it = &p.items[0];
    assert!(it.issue.comments.is_empty() && it.issue.description.is_empty());
    let d = storage::issue_detail(&pool, A, &it.issue.id, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(d.version, it.version);
    assert_ne!(d.issue.description, "");
}

#[tokio::test]
async fn hidden_from_other_account() {
    let (pool, now) = setup().await;
    let p = list(&pool, A, q(None, None), now).await;
    let id = p.items[0].issue.id.clone();
    let other = list(&pool, B, q(None, None), now).await;
    assert!(other.items.iter().all(|i| i.issue.id != id));
    assert!(
        storage::issue_detail(&pool, B, &id, now)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn stale_version_action_is_rejected() {
    let (pool, now) = setup().await;
    let p = list(&pool, A, q(None, None), now).await;
    let it = &p.items[0];
    let bad = IssueAction {
        version: it.version + 1,
        action: "pin".into(),
    };
    assert!(
        !storage::act_on_issue(&pool, A, &it.issue.id, &bad, now)
            .await
            .unwrap()
    );
    let good = IssueAction {
        version: it.version,
        action: "pin".into(),
    };
    assert!(
        storage::act_on_issue(&pool, A, &it.issue.id, &good, now)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn pin_seen_day_unsnooze_cycle() {
    let (pool, now) = setup().await;
    let p = list(&pool, A, q(None, None), now).await;
    let it = &p.items[0];
    let id = it.issue.id.clone();
    let mut v = it.version;
    let act = |a: &str, v: i64| IssueAction {
        version: v,
        action: a.into(),
    };

    assert!(
        storage::act_on_issue(&pool, A, &id, &act("seen", v), now)
            .await
            .unwrap()
    );
    let d = storage::issue_detail(&pool, A, &id, now)
        .await
        .unwrap()
        .unwrap();
    assert!(!d.unread);
    v += 1;
    assert_eq!(d.version, v);

    assert!(
        storage::act_on_issue(&pool, A, &id, &act("pin", v), now)
            .await
            .unwrap()
    );
    let d = storage::issue_detail(&pool, A, &id, now)
        .await
        .unwrap()
        .unwrap();
    assert!(d.pinned);
    v += 1;
    assert_eq!(d.version, v);

    assert!(
        storage::act_on_issue(&pool, A, &id, &act("day", v), now)
            .await
            .unwrap()
    );
    let d = storage::issue_detail(&pool, A, &id, now)
        .await
        .unwrap()
        .unwrap();
    let s = d.snoozed_until.expect("snoozed after day");
    assert!(s > now && s <= now + Duration::days(1));
    assert!(!d.needs_attention, "snoozed issue must not need attention");
    v += 1;
    assert_eq!(d.version, v);

    assert!(
        storage::act_on_issue(&pool, A, &id, &act("unpin", v), now)
            .await
            .unwrap()
    );
    v += 1;
    assert!(
        storage::act_on_issue(&pool, A, &id, &act("unsnooze", v), now)
            .await
            .unwrap()
    );
    let d = storage::issue_detail(&pool, A, &id, now)
        .await
        .unwrap()
        .unwrap();
    assert!(d.snoozed_until.is_none());
    assert!(!d.pinned);
    assert_eq!(d.version, v + 1);
}

#[tokio::test]
async fn issue_links_follow_the_pull_request_scope() {
    let (pool, now) = setup().await;
    let item = storage::issue_detail(&pool, A, "I_demo_3", now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(item.linked_prs.len(), 1);
    assert_eq!(item.linked_prs[0].number, 22);
    assert_eq!(item.linked_prs[0].view, "maintainer");
    sqlx::query("UPDATE issue_refs SET visible=0 WHERE account_id=?1")
        .bind(A)
        .execute(&pool)
        .await
        .unwrap();
    let item = storage::issue_detail(&pool, A, "I_demo_3", now)
        .await
        .unwrap()
        .unwrap();
    assert!(item.linked_prs.is_empty());
}

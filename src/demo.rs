//! Deterministic synthetic data. All organisations, repositories and people are fictional.

use std::collections::HashMap;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::ci_timings::{
    CiFetchState, CiJobInput, CiRunInput, CiStepRecord, normalize_runner_profile,
};
use crate::domain::RepoPermission;
use crate::storage::resolve_scope;

const VIEWER: &str = "demo-dev";
const SEED: u64 = 0x5EED_2026_1226_0001;
const DEFAULT_PRS: usize = 180;
const SCALE_REPOS: usize = 100;
const AUTHORS: [&str; 6] = [
    "mira-k",
    "jonas-w",
    "priya-s",
    "lee-arden",
    "sofia-m",
    "kenji-t",
];
const TOPICS: [&str; 8] = [
    "Add retry budget",
    "Fix race in scheduler",
    "Refactor config loader",
    "Speed up parser",
    "Document public API",
    "Bump toolchain",
    "Handle empty input",
    "Add tracing spans",
];

#[derive(Debug, Clone, Default)]
pub struct DemoStats {
    pub repositories: usize,
    pub pull_requests: usize,
    pub check_runs: usize,
    pub reviews: usize,
    pub events: usize,
}

/// `xorshift64*`
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound.max(1)
    }

    fn int(&mut self, bound: u64) -> i64 {
        i64::try_from(self.below(bound)).unwrap_or(0)
    }

    fn index(&mut self, len: usize) -> usize {
        let bound = u64::try_from(len).unwrap_or(1);
        usize::try_from(self.below(bound)).unwrap_or(0)
    }

    fn sha(&mut self) -> String {
        format!(
            "{:016x}{:016x}{:08x}",
            self.next(),
            self.next(),
            self.next() >> 32
        )
    }
}

fn ts(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::AutoSi, false)
}

struct Repo {
    owner: String,
    name: String,
    permission: RepoPermission,
    archived: bool,
    write_opt_in: bool,
    manual: Option<bool>,
}

impl Repo {
    fn id(&self) -> String {
        format!("R_{}_{}", self.owner, self.name)
    }

    fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

fn curated_repos() -> Vec<Repo> {
    use RepoPermission::{Admin, Maintain, Read, Triage, Write};
    let specs = [
        ("demo-dev", "dotfiles", Admin),
        ("demo-dev", "horizon-notes", Admin),
        ("demo-dev", "pico-cache", Admin),
        ("orbit-rs", "orbit-core", Admin),
        ("orbit-rs", "orbit-cli", Maintain),
        ("orbit-rs", "orbit-docs", Write),
        ("vela-ui", "vela-kit", Maintain),
        ("vela-ui", "vela-icons", Write),
        ("vela-ui", "vela-site", Triage),
        ("quasar-db", "planner", Admin),
        ("quasar-db", "storage-engine", Maintain),
        ("quasar-db", "client-py", Read),
        ("ferrum-io", "http-proxy", Maintain),
        ("ferrum-io", "tls-shim", Write),
        ("luma-gfx", "shader-lab", Admin),
        ("luma-gfx", "legacy-renderer", Admin),
        ("nova-cli", "nova-sync", Maintain),
        ("nova-cli", "nova-plugins", Admin),
        ("rust-lang-sim", "async-rt", Read),
        ("serde-sim", "typed-codec", Read),
        ("tokio-sim", "bytes-lite", Read),
        ("demo-dev", "old-homework", Admin),
    ];
    specs
        .into_iter()
        .map(|(owner, name, permission)| Repo {
            owner: owner.to_owned(),
            name: name.to_owned(),
            permission,
            archived: matches!(name, "legacy-renderer" | "old-homework"),
            write_opt_in: name == "vela-icons",
            manual: (name == "nova-plugins").then_some(false),
        })
        .collect()
}

fn scale_repos() -> Vec<Repo> {
    let mut repos = curated_repos();
    for i in repos.len()..SCALE_REPOS {
        repos.push(Repo {
            owner: ["orbit-rs", "vela-ui", "quasar-db", "ferrum-io"][i % 4].to_owned(),
            name: format!("module-{i:03}"),
            permission: if i % 5 == 0 {
                RepoPermission::Write
            } else {
                RepoPermission::Maintain
            },
            archived: false,
            write_opt_in: i % 10 == 0,
            manual: None,
        });
    }
    repos
}

#[allow(clippy::struct_excessive_bools)]
struct Pr {
    id: String,
    repo: String,
    number: i64,
    title: String,
    author: String,
    state: &'static str,
    draft: bool,
    head_repo: String,
    head_ref: String,
    head_sha: String,
    base_ref: String,
    head_deleted: bool,
    mergeable: &'static str,
    review_decision: Option<&'static str>,
    observable: bool,
    artifacts_complete: bool,
    created: DateTime<Utc>,
    updated: DateTime<Utc>,
    human_at: DateTime<Utc>,
    ended: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct Batch {
    repos: Vec<Value>,
    scopes: Vec<Value>,
    prs: Vec<Value>,
    roles: Vec<Value>,
    reviews: Vec<Value>,
    threads: Vec<Value>,
    comments: Vec<Value>,
    checks: Vec<Value>,
    artifacts: Vec<Value>,
    issues: Vec<Value>,
    edges: Vec<Value>,
    events: Vec<Value>,
}

impl Batch {
    fn repo(&mut self, repo: &Repo, now: DateTime<Utc>) {
        let owned = repo.owner == VIEWER;
        let (included, reason) =
            resolve_scope(repo.permission, owned, repo.write_opt_in, repo.manual);
        self.repos.push(json!({
            "id": repo.id(), "owner": repo.owner, "name": repo.name,
            "full_name": repo.full_name(),
            "owner_type": if owned { "user" } else { "organization" },
            "visibility": if owned { "private" } else { "public" },
            "is_archived": repo.archived, "permission": repo.permission.as_str(),
            "checked_at": ts(now),
        }));
        self.scopes.push(json!({
            "repo_id": repo.id(), "included": included, "reason": reason.as_str(),
            "manual_override": repo.manual, "write_opt_in": repo.write_opt_in,
            "evidence": format!("demo permission={}", repo.permission.as_str()),
            "checked_at": ts(now),
        }));
    }

    fn pr(&mut self, pr: &Pr, rng: &mut Rng, now: DateTime<Utc>) {
        let merged = (pr.state == "merged").then_some(pr.ended).flatten();
        self.prs.push(json!({
            "id": pr.id, "repo_id": pr.repo, "number": pr.number,
            "author_id": format!("U_{}", pr.author), "author": pr.author,
            "author_is_bot": pr.author.ends_with("[bot]"), "title": pr.title,
            "state": pr.state, "draft": pr.draft, "head_repo": pr.head_repo,
            "head_ref": pr.head_ref, "head_sha": pr.head_sha, "head_deleted": pr.head_deleted,
            "base_ref": pr.base_ref, "base_sha": rng.sha(), "mergeable": pr.mergeable,
            "review_decision": pr.review_decision, "observable": pr.observable,
            "additions": rng.int(900), "deletions": rng.int(300),
            "changed_files": 1 + rng.int(20), "commits": 1 + rng.int(8),
            "labels": if pr.number % 3 == 0 { json!(["bug"]) } else { json!([]) },
            "created": ts(pr.created), "updated": ts(pr.updated), "human_at": ts(pr.human_at),
            "closed": pr.ended.map(ts), "merged": merged.map(ts),
            "artifacts_complete": pr.artifacts_complete, "synced": ts(now),
        }));
        if pr.author == VIEWER {
            self.roles.push(json!({"pr_id": pr.id, "role": "authored"}));
        }
        // Visibility in the maintainer view is decided by the repository scope.
        self.roles
            .push(json!({"pr_id": pr.id, "role": "maintainer"}));
        self.event(
            &pr.id,
            "opened",
            &pr.author,
            "Pull request opened",
            pr.created,
        );
    }

    fn event(&mut self, pr: &str, kind: &str, actor: &str, summary: &str, at: DateTime<Utc>) {
        let id = format!("EV_{}", self.events.len());
        self.events.push(json!({
            "id": id, "pr_id": pr, "type": kind, "actor": actor,
            "is_bot": actor.ends_with("[bot]"), "summary": summary, "at": ts(at),
        }));
    }

    fn check(&mut self, pr: &Pr, sha: &str, name: &str, outcome: &str) {
        let id = format!("CK_{}", self.checks.len());
        let pending = outcome == "pending";
        self.checks.push(json!({
            "id": id, "pr_id": pr.id, "sha": sha, "name": name,
            "status": if pending { "in_progress" } else { "completed" },
            "conclusion": (!pending).then_some(outcome),
            "required": name == "build",
            "started": ts(pr.updated), "completed": (!pending).then(|| ts(pr.updated)),
        }));
    }

    fn review(&mut self, pr: &Pr, reviewer: &str, state: &str, sha: &str, at: DateTime<Utc>) {
        let id = format!("RV_{}", self.reviews.len());
        self.reviews.push(json!({
            "id": id, "pr_id": pr.id, "reviewer": reviewer, "state": state,
            "sha": sha, "at": ts(at),
        }));
    }

    fn thread(&mut self, pr: &Pr, resolved: bool, outdated: bool) {
        let id = format!("TH_{}", self.threads.len());
        self.threads.push(json!({
            "id": id, "pr_id": pr.id, "path": "src/lib.rs",
            "line": 10 + self.threads.len() % 90,
            "resolved": resolved, "outdated": outdated, "at": ts(pr.updated),
        }));
        self.comment(
            pr,
            Some(&id),
            "sofia-m",
            "Could this handle the empty case?",
            pr.updated,
        );
    }

    fn comment(
        &mut self,
        pr: &Pr,
        thread: Option<&str>,
        author: &str,
        body: &str,
        at: DateTime<Utc>,
    ) {
        let id = format!("CM_{}", self.comments.len());
        self.comments.push(json!({
            "id": id, "pr_id": pr.id, "thread_id": thread,
            "kind": if thread.is_some() { "review" } else { "issue" },
            "author": author, "is_bot": author.ends_with("[bot]"), "body": body, "at": ts(at),
        }));
    }

    fn artifact(&mut self, pr: &Pr, artifact: &str, sha: Option<&str>, at: DateTime<Utc>) {
        let version = format!("AV_{}", self.artifacts.len());
        self.artifacts.push(json!({
            "pr_id": pr.id, "artifact_id": artifact, "version_id": version,
            "name": "test-report", "sha": sha, "at": ts(at),
        }));
    }

    fn issue(&mut self, pr: &Pr, repo: &str, number: i64, kind: &str) {
        let id = format!("IS_{}", self.issues.len());
        self.issues.push(json!({
            "id": id, "pr_id": pr.id, "repo": repo, "number": number, "kind": kind,
            "title": format!("Demo issue {number}"),
            "url": format!("https://github.com/{repo}/issues/{number}"),
        }));
    }

    fn edge(&mut self, pr: &Pr, parent: Option<&str>, label: &str, kind: &str, evidence: &str) {
        let id = format!("DE_{}", self.edges.len());
        self.edges.push(json!({
            "id": id, "pr_id": pr.id, "parent": parent, "label": label,
            "kind": kind, "evidence": evidence,
        }));
    }

    #[allow(clippy::too_many_lines)]
    async fn flush(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        account_id: &str,
    ) -> anyhow::Result<()> {
        // Order matters: parents before children.
        let inserts: [(&'static str, &Vec<Value>); 12] = [
            (
                "INSERT INTO repositories (account_id, id, owner, name, full_name, owner_type,
                   visibility, is_archived, permission, last_auth_check)
                 SELECT ?1, value->>'id', value->>'owner', value->>'name', value->>'full_name',
                   value->>'owner_type', value->>'visibility', value->>'is_archived',
                   value->>'permission', value->>'checked_at' FROM json_each(?2)",
                &self.repos,
            ),
            (
                "INSERT INTO repo_scopes (account_id, repo_id, included, reason, manual_override,
                   write_opt_in, permission_evidence, checked_at)
                 SELECT ?1, value->>'repo_id', value->>'included', value->>'reason',
                   value->>'manual_override', value->>'write_opt_in', value->>'evidence',
                   value->>'checked_at' FROM json_each(?2)",
                &self.scopes,
            ),
            (
                "INSERT INTO pull_requests (account_id, id, base_repo_id, number, author_id,
                   author_login, author_is_bot, title, state, is_draft, head_repo_full_name,
                   head_ref, head_sha, head_ref_deleted, base_ref, base_sha, mergeable,
                   review_decision, checks_observable, additions, deletions, changed_files,
                   commits, labels_json, created_at, updated_at, closed_at, merged_at,
                   last_human_activity_at, last_activity_at, last_meaningful_event_at,
                   artifact_coverage_complete, artifact_checked_at, synced_at)
                 SELECT ?1, value->>'id', value->>'repo_id', value->>'number', value->>'author_id',
                   value->>'author', value->>'author_is_bot', value->>'title', value->>'state',
                   value->>'draft', value->>'head_repo', value->>'head_ref', value->>'head_sha',
                   value->>'head_deleted', value->>'base_ref', value->>'base_sha',
                   value->>'mergeable', value->>'review_decision', value->>'observable',
                   value->>'additions', value->>'deletions', value->>'changed_files',
                   value->>'commits', value->'labels', value->>'created', value->>'updated',
                   value->>'closed', value->>'merged', value->>'human_at', value->>'updated',
                   value->>'updated', value->>'artifacts_complete', value->>'synced',
                   value->>'synced' FROM json_each(?2)",
                &self.prs,
            ),
            (
                "INSERT INTO pr_roles (account_id, pr_id, role)
                 SELECT ?1, value->>'pr_id', value->>'role' FROM json_each(?2)",
                &self.roles,
            ),
            (
                "INSERT INTO pr_reviews (account_id, id, pr_id, reviewer_login, state, commit_sha,
                   submitted_at)
                 SELECT ?1, value->>'id', value->>'pr_id', value->>'reviewer', value->>'state',
                   value->>'sha', value->>'at' FROM json_each(?2)",
                &self.reviews,
            ),
            (
                "INSERT INTO review_threads (account_id, id, pr_id, path, line, is_resolved,
                   is_outdated, updated_at)
                 SELECT ?1, value->>'id', value->>'pr_id', value->>'path', value->>'line',
                   value->>'resolved', value->>'outdated', value->>'at' FROM json_each(?2)",
                &self.threads,
            ),
            (
                "INSERT INTO comments (account_id, id, pr_id, thread_id, kind, author_login,
                   author_is_bot, body_excerpt, created_at)
                 SELECT ?1, value->>'id', value->>'pr_id', value->>'thread_id', value->>'kind',
                   value->>'author', value->>'is_bot', value->>'body', value->>'at'
                 FROM json_each(?2)",
                &self.comments,
            ),
            (
                "INSERT INTO check_runs (account_id, id, pr_id, head_sha, name, provider, status,
                   conclusion, is_required, started_at, completed_at)
                 SELECT ?1, value->>'id', value->>'pr_id', value->>'sha', value->>'name',
                   'github-actions', value->>'status', value->>'conclusion', value->>'required',
                   value->>'started', value->>'completed' FROM json_each(?2)",
                &self.checks,
            ),
            (
                "INSERT INTO pr_artifact_versions (account_id, pr_id, artifact_id, version_id,
                   number, name, artifact_type, commit_oid, actor_login, created_at, updated_at,
                   fetched_at)
                 SELECT ?1, value->>'pr_id', value->>'artifact_id', value->>'version_id', 1,
                   value->>'name', 'markdown', value->>'sha', 'ci[bot]', value->>'at',
                   value->>'at', value->>'at' FROM json_each(?2)",
                &self.artifacts,
            ),
            (
                "INSERT INTO issue_refs (account_id, id, pr_id, issue_repo, issue_number, title,
                   state, link_kind, url)
                 SELECT ?1, value->>'id', value->>'pr_id', value->>'repo', value->>'number',
                   value->>'title', 'open', value->>'kind', value->>'url' FROM json_each(?2)",
                &self.issues,
            ),
            (
                "INSERT INTO dependency_edges (account_id, id, pr_id, parent_pr_id, parent_label,
                   kind, evidence)
                 SELECT ?1, value->>'id', value->>'pr_id', value->>'parent', value->>'label',
                   value->>'kind', value->>'evidence' FROM json_each(?2)",
                &self.edges,
            ),
            (
                "INSERT INTO pr_events (account_id, id, pr_id, event_type, actor_login,
                   actor_is_bot, summary, source_at, observed_at)
                 SELECT ?1, value->>'id', value->>'pr_id', value->>'type', value->>'actor',
                   value->>'is_bot', value->>'summary', value->>'at', value->>'at'
                 FROM json_each(?2)",
                &self.events,
            ),
        ];
        for (sql, rows) in inserts {
            if !rows.is_empty() {
                sqlx::query(sql)
                    .bind(account_id)
                    .bind(serde_json::to_string(rows)?)
                    .execute(&mut **tx)
                    .await?;
            }
        }
        Ok(())
    }
}

/// An open, mergeable, one-day-old PR by an outside contributor.
fn template(
    id: &str,
    repo: &str,
    number: i64,
    title: &str,
    rng: &mut Rng,
    now: DateTime<Utc>,
) -> Pr {
    let (owner, name) = repo.split_once('/').unwrap_or((VIEWER, repo));
    let updated = now - Duration::hours(2);
    Pr {
        id: id.to_owned(),
        repo: format!("R_{owner}_{name}"),
        number,
        title: title.to_owned(),
        author: AUTHORS[rng.index(AUTHORS.len())].to_owned(),
        state: "open",
        draft: false,
        head_repo: repo.to_owned(),
        head_ref: format!("feature/{number}"),
        head_sha: rng.sha(),
        base_ref: "main".to_owned(),
        head_deleted: false,
        mergeable: "mergeable",
        review_decision: None,
        observable: true,
        artifacts_complete: true,
        created: now - Duration::days(1),
        updated,
        human_at: updated,
        ended: None,
    }
}

#[allow(clippy::too_many_lines)]
fn edge_cases(b: &mut Batch, rng: &mut Rng, now: DateTime<Utc>) {
    let ago = |hours: i64| now - Duration::hours(hours);

    let pr = template(
        "PR_edge_01",
        "orbit-rs/orbit-core",
        1,
        "Incoming PR with no reviewer",
        rng,
        now,
    );
    b.pr(&pr, rng, now);
    b.check(&pr, &pr.head_sha, "build", "success");

    let mut pr = template(
        "PR_edge_02",
        "ferrum-io/http-proxy",
        2,
        "External fork contribution",
        rng,
        now,
    );
    pr.head_repo = "jonas-w/http-proxy".into();
    pr.author = "jonas-w".into();
    b.pr(&pr, rng, now);
    b.check(&pr, &pr.head_sha, "build", "success");

    let mut pr = template(
        "PR_edge_03",
        "demo-dev/pico-cache",
        3,
        "Dual role: my PR in my repo",
        rng,
        now,
    );
    pr.author = VIEWER.into();
    b.pr(&pr, rng, now);
    b.check(&pr, &pr.head_sha, "build", "success");

    let mut pr = template(
        "PR_edge_04",
        "vela-ui/vela-kit",
        4,
        "Dismissed approval",
        rng,
        now,
    );
    pr.review_decision = Some("REVIEW_REQUIRED");
    b.pr(&pr, rng, now);
    b.check(&pr, &pr.head_sha, "build", "success");
    b.review(&pr, "priya-s", "DISMISSED", &pr.head_sha, ago(5));
    b.event(
        &pr.id,
        "review_dismissed",
        "priya-s",
        "Approval dismissed",
        ago(4),
    );

    let mut pr = template(
        "PR_edge_05",
        "orbit-rs/orbit-cli",
        5,
        "Changes requested, then new push",
        rng,
        now,
    );
    pr.review_decision = Some("CHANGES_REQUESTED");
    let old = rng.sha();
    b.pr(&pr, rng, now);
    b.check(&pr, &pr.head_sha, "build", "success");
    b.review(&pr, "sofia-m", "CHANGES_REQUESTED", &old, ago(10));
    b.event(&pr.id, "pushed", &pr.author, "New commits pushed", ago(2));

    let pr = template(
        "PR_edge_06",
        "luma-gfx/shader-lab",
        6,
        "Old green check, current HEAD fails",
        rng,
        now,
    );
    let old = rng.sha();
    b.pr(&pr, rng, now);
    b.check(&pr, &old, "build", "success");
    b.check(&pr, &pr.head_sha, "build", "failure");

    let mut pr = template(
        "PR_edge_07a",
        "nova-cli/nova-sync",
        7,
        "Mergeability unknown",
        rng,
        now,
    );
    pr.mergeable = "unknown";
    b.pr(&pr, rng, now);
    b.check(&pr, &pr.head_sha, "build", "success");

    let mut pr = template(
        "PR_edge_07b",
        "nova-cli/nova-sync",
        17,
        "Merge conflict",
        rng,
        now,
    );
    pr.mergeable = "conflicting";
    b.pr(&pr, rng, now);
    b.check(&pr, &pr.head_sha, "build", "success");

    let pr = template(
        "PR_edge_08a",
        "demo-dev/horizon-notes",
        18,
        "No checks configured",
        rng,
        now,
    );
    b.pr(&pr, rng, now);

    let mut pr = template(
        "PR_edge_08b",
        "demo-dev/horizon-notes",
        19,
        "Checks and deployments not readable",
        rng,
        now,
    );
    pr.observable = false;
    b.pr(&pr, rng, now);
    b.event(
        &pr.id,
        "coverage",
        "sync[bot]",
        "Deployment status unknown: missing permission",
        ago(1),
    );

    let pr = template(
        "PR_edge_09",
        "vela-ui/vela-kit",
        20,
        "Unresolved and outdated threads",
        rng,
        now,
    );
    b.pr(&pr, rng, now);
    b.check(&pr, &pr.head_sha, "build", "success");
    b.thread(&pr, false, false);
    b.thread(&pr, false, true);
    b.thread(&pr, true, false);

    let mut pr = template(
        "PR_edge_10",
        "orbit-rs/orbit-core",
        21,
        "Recent bot comment, old human activity",
        rng,
        now,
    );
    pr.created = ago(24 * 20);
    pr.human_at = ago(24 * 12);
    pr.updated = ago(1);
    b.pr(&pr, rng, now);
    b.comment(
        &pr,
        None,
        "mira-k",
        "I will look at this later.",
        ago(24 * 12),
    );
    b.comment(
        &pr,
        None,
        "coverage[bot]",
        "Coverage report updated.",
        ago(1),
    );

    let pr = template(
        "PR_edge_11",
        "orbit-rs/orbit-core",
        22,
        "Closes one issue, mentions #123",
        rng,
        now,
    );
    b.pr(&pr, rng, now);
    b.issue(&pr, "orbit-rs/orbit-core", 122, "closing");
    b.issue(&pr, "orbit-rs/orbit-core", 123, "mention");

    let repo = "quasar-db/planner";
    let mut parent = template(
        "PR_edge_12_8",
        repo,
        8,
        "Stack base: collect statistics",
        rng,
        now,
    );
    parent.head_ref = "stack/stats".into();
    let mut child = template("PR_edge_12_9", repo, 9, "Stack child: cost model", rng, now);
    child.base_ref = "stack/stats".into();
    child.head_ref = "stack/cost".into();
    let mut first = template("PR_edge_12_10", repo, 10, "Cycle candidate A", rng, now);
    first.head_ref = "cycle/a".into();
    first.base_ref = "cycle/b".into();
    let mut second = template("PR_edge_12_11", repo, 11, "Cycle candidate B", rng, now);
    second.head_ref = "cycle/b".into();
    second.base_ref = "cycle/a".into();
    let mut orphan = template(
        "PR_edge_12_12",
        repo,
        12,
        "Base branch was deleted",
        rng,
        now,
    );
    orphan.base_ref = "removed/base".into();
    orphan.head_deleted = true;
    for pr in [&parent, &child, &first, &second, &orphan] {
        b.pr(pr, rng, now);
        b.check(pr, &pr.head_sha, "build", "success");
    }
    b.edge(
        &child,
        Some(&parent.id),
        "#8",
        "branch_heuristic",
        "base ref equals head ref of #8",
    );
    b.edge(
        &first,
        Some(&second.id),
        "#11",
        "cycle",
        "branch refs form a cycle",
    );
    b.edge(
        &second,
        Some(&first.id),
        "#10",
        "cycle",
        "branch refs form a cycle",
    );
    b.edge(
        &orphan,
        None,
        "removed/base",
        "deleted_branch",
        "base branch no longer exists",
    );

    let repo = "luma-gfx/shader-lab";
    let pr = template("PR_edge_13a", repo, 30, "Artifact: current HEAD", rng, now);
    b.pr(&pr, rng, now);
    b.artifact(&pr, "A1", Some(&pr.head_sha), ago(1));

    let pr = template("PR_edge_13b", repo, 31, "Artifact: stale only", rng, now);
    let old = rng.sha();
    b.pr(&pr, rng, now);
    b.artifact(&pr, "A2", Some(&old), ago(20));

    let pr = template("PR_edge_13c", repo, 32, "Artifact: unbound", rng, now);
    b.pr(&pr, rng, now);
    b.artifact(&pr, "A3", None, ago(3));

    let mut pr = template(
        "PR_edge_13d",
        repo,
        33,
        "Artifact: coverage incomplete",
        rng,
        now,
    );
    pr.artifacts_complete = false;
    b.pr(&pr, rng, now);

    let pr = template(
        "PR_edge_13e",
        repo,
        34,
        "Artifact: verified empty",
        rng,
        now,
    );
    b.pr(&pr, rng, now);

    let pr = template(
        "PR_edge_13f",
        repo,
        35,
        "Artifact: newer version on another SHA",
        rng,
        now,
    );
    let other = rng.sha();
    b.pr(&pr, rng, now);
    b.artifact(&pr, "A6", Some(&pr.head_sha), ago(8));
    b.artifact(&pr, "A6", Some(&other), ago(1));
}

fn generated(
    b: &mut Batch,
    repo: &Repo,
    serial: usize,
    number: i64,
    rng: &mut Rng,
    now: DateTime<Utc>,
) {
    let title = format!("{} ({serial})", TOPICS[rng.index(TOPICS.len())]);
    let id = format!("PR_gen_{serial:06}");
    let mut pr = template(&id, &repo.full_name(), number, &title, rng, now);
    // Read-only upstream repositories only ever show the viewer's own contributions.
    if repo.permission == RepoPermission::Read || rng.below(10) == 0 {
        pr.author = VIEWER.into();
    }
    let age = 2 + rng.int(24 * 60);
    pr.created = now - Duration::hours(age);
    let idle = rng.int(u64::try_from(age.min(24 * 14)).unwrap_or(1));
    pr.updated = now - Duration::hours(idle);
    pr.human_at = pr.updated;
    pr.draft = rng.below(10) == 0;
    pr.mergeable = match rng.below(100) {
        0..85 => "mergeable",
        85..93 => "conflicting",
        _ => "unknown",
    };
    pr.state = match rng.below(100) {
        0..80 => "open",
        80..93 => "merged",
        _ => "closed",
    };
    pr.ended = (pr.state != "open").then_some(pr.updated);
    let review = match rng.below(100) {
        0..30 => Some("APPROVED"),
        30..42 => Some("CHANGES_REQUESTED"),
        _ => None,
    };
    pr.review_decision = review;
    b.pr(&pr, rng, now);
    let outcome = match rng.below(100) {
        0..60 => Some("success"),
        60..75 => Some("failure"),
        75..85 => Some("pending"),
        85..90 => Some("neutral"),
        _ => None,
    };
    if let Some(outcome) = outcome {
        b.check(&pr, &pr.head_sha, "build", outcome);
    }
    if let Some(state) = review {
        let at = pr.created + (pr.updated - pr.created) / 2;
        b.review(&pr, "review-lead", state, &pr.head_sha, at);
    }
    if rng.below(5) == 0 {
        b.thread(&pr, rng.below(2) == 0, rng.below(4) == 0);
    }
}

async fn insert_account(
    tx: &mut Transaction<'_, Sqlite>,
    account_id: &str,
    login: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM accounts WHERE id = ?1")
        .bind(account_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "INSERT INTO accounts (id, github_node_id, login, name, auth_mode, coverage_complete,
           last_sync_at, created_at)
         VALUES (?1, ?2, ?3, 'Demo User', 'demo', 1, ?4, ?4)",
    )
    .bind(account_id)
    .bind(format!("U_{login}"))
    .bind(login)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO sync_cursors (account_id, scope, last_success_at, coverage_complete)
         VALUES (?1, 'demo', ?2, 1)",
    )
    .bind(account_id)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

const ISSUE_TOPICS: [(&str, &str, &str, &str); 11] = [
    (
        "CI cache misses after a clean checkout",
        "ci",
        "The cache key includes the temporary build directory. Two runs of the same commit download every dependency again.",
        "I can reproduce this on a fresh runner. I will try a relative path.",
    ),
    (
        "Export filtered results as CSV",
        "enhancement",
        "Keep the current column order when exporting a filtered list.",
        "Including a header row would help with imports.",
    ),
    (
        "Document the first deployment",
        "documentation",
        "The quick start skips the initial configuration step.",
        "The example now includes the config file.",
    ),
    (
        "Worker memory keeps growing after retries",
        "bug",
        "Memory stays high after the retry queue drains.",
        "I narrowed it down to the response buffer.",
    ),
    (
        "Use native path separators on Windows",
        "bug",
        "A mixed path breaks the file picker when the home directory contains spaces.",
        "The fixture now uses a directory name with spaces.",
    ),
    (
        "Support keyboard navigation in search",
        "accessibility",
        "Tab skips the first result after typing a query.",
        "Focus should stay in the search box until the first arrow key.",
    ),
    (
        "Avoid duplicate notifications on reconnect",
        "bug",
        "Restoring the connection delivers the same event twice.",
        "I added a reproduction with a delayed acknowledgement.",
    ),
    (
        "Refresh the dependency policy",
        "maintenance",
        "List the supported runtime versions and the upgrade window.",
        "The current release still supports both versions.",
    ),
    (
        "Time out stalled downloads",
        "enhancement",
        "A stalled transfer blocks the next job in the queue.",
        "An idle timeout should be enough.",
    ),
    (
        "Add dark mode to the dashboard",
        "design",
        "Respect the system theme on first use.",
        "Can we also save a manual preference?",
    ),
    (
        "Quick start refers to an old flag",
        "documentation",
        "The example command exits with an unknown option.",
        "The new command is in the installation guide.",
    ),
];

fn demo_issues(repos: &[Repo], now: DateTime<Utc>) -> Vec<crate::issues::IssueInput> {
    use crate::issues::{IssueComment, IssueRecord};
    use crate::storage::DiscoveredRepoInput;

    let mut out = Vec::new();
    for (n, repo) in repos.iter().cycle().take(100).enumerate() {
        let i = i64::try_from(n).unwrap_or_default();
        let owned = repo.owner == VIEWER;
        let disc = DiscoveredRepoInput {
            id: repo.id(),
            owner: repo.owner.clone(),
            name: repo.name.clone(),
            full_name: repo.full_name(),
            owner_type: if owned { "user" } else { "organization" }.to_string(),
            visibility: if owned { "private" } else { "public" }.into(),
            is_archived: repo.archived,
            is_fork: false,
            permission: repo.permission,
            permission_evidence: "demo fixture".to_string(),
            default_branch: Some("main".to_string()),
        };

        let (title, label, description, comment) = ISSUE_TOPICS[n % ISSUE_TOPICS.len()];
        let authored = n % 3 == 1;
        let author = if authored {
            VIEWER
        } else {
            AUTHORS[n % AUTHORS.len()]
        };
        let updated_at = now - Duration::minutes(11 + i * (i + 1) * 5);
        let closed = n % 5 == 2;
        let comments = if n % 4 == 2 {
            Vec::new()
        } else {
            vec![IssueComment {
                id: format!("IC_{n}"),
                author: Some(AUTHORS[(n + 2) % AUTHORS.len()].into()),
                text: comment.into(),
                created_at: updated_at,
            }]
        };
        let issue = IssueRecord {
            id: format!("I_demo_{n}"),
            number: if n == 3 && repo.full_name() == "orbit-rs/orbit-core" {
                122
            } else {
                9001 + i
            },
            title: title.into(),
            state: if closed { "closed" } else { "open" }.into(),
            reason: closed.then(|| {
                if n % 2 == 0 {
                    "completed"
                } else {
                    "not_planned"
                }
                .into()
            }),
            author: Some(author.into()),
            authored,
            labels: vec![label.into()],
            assignees: match n % 4 {
                0 => vec![VIEWER.into()],
                2 => vec![AUTHORS[(n + 1) % AUTHORS.len()].into()],
                _ => vec![],
            },
            milestone: (n % 3 == 0).then(|| "v2.0".into()),
            created_at: updated_at - Duration::days(3),
            updated_at,
            closed_at: closed.then_some(updated_at),
            comments_count: i64::from(!comments.is_empty()),
            description: description.into(),
            comments,
            locked: closed && n % 2 == 0,
        };
        out.push(crate::issues::IssueInput { repo: disc, issue });
    }
    out
}

/// Replaces all data of `account_id` with demo data in one transaction.
pub async fn seed_demo_data(
    pool: &SqlitePool,
    account_id: &str,
    scale: Option<usize>,
    now: DateTime<Utc>,
) -> anyhow::Result<DemoStats> {
    let now = DateTime::from_timestamp(now.timestamp(), 0).unwrap_or(now);
    let mut rng = Rng(SEED);
    let mut batch = Batch::default();
    let repos = if scale.is_some() {
        scale_repos()
    } else {
        curated_repos()
    };
    for repo in &repos {
        batch.repo(repo, now);
    }
    if scale.is_none() {
        edge_cases(&mut batch, &mut rng, now);
    }
    let target = scale.unwrap_or(DEFAULT_PRS);
    let mut numbers: HashMap<String, i64> = HashMap::new();
    let mut serial = 0;
    while batch.prs.len() < target {
        let repo = &repos[serial % repos.len()];
        // Generated numbers start above every curated number.
        let number = numbers.entry(repo.id()).or_insert(100);
        *number += 1;
        generated(&mut batch, repo, serial, *number, &mut rng, now);
        serial += 1;
    }

    let mut tx = pool.begin().await?;
    insert_account(&mut tx, account_id, VIEWER, now).await?;
    batch.flush(&mut tx, account_id).await?;
    tx.commit().await?;
    let generation = crate::storage::get_connection_generation(pool, account_id).await?;
    crate::storage::save_issues_guarded(
        pool,
        account_id,
        generation,
        &demo_issues(&repos, now),
        &[],
    )
    .await?;
    crate::storage::set_issues_complete(pool, account_id, generation, true).await?;
    if scale.is_none() {
        seed_demo_ci_timings(pool, account_id, generation, now).await?;
        seed_demo_native_stacks(pool, account_id, generation, now).await?;
    }

    Ok(DemoStats {
        repositories: batch.repos.len(),
        pull_requests: batch.prs.len(),
        check_runs: batch.checks.len(),
        reviews: batch.reviews.len(),
        events: batch.events.len(),
    })
}

struct DemoCiPr {
    id: &'static str,
    repo_id: String,
    full_name: String,
    head_sha: String,
    number: i64,
    base_ref: String,
}

async fn demo_ci_pr(
    pool: &SqlitePool,
    account_id: &str,
    pr_id: &'static str,
) -> anyhow::Result<DemoCiPr> {
    let row = sqlx::query(
        "SELECT p.base_repo_id, r.full_name, p.head_sha, p.number, p.base_ref
         FROM pull_requests p
         JOIN repositories r ON r.account_id = p.account_id AND r.id = p.base_repo_id
         WHERE p.account_id = ?1 AND p.id = ?2",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_one(pool)
    .await?;
    Ok(DemoCiPr {
        id: pr_id,
        repo_id: row.try_get("base_repo_id")?,
        full_name: row.try_get("full_name")?,
        head_sha: row.try_get("head_sha")?,
        number: row.try_get("number")?,
        base_ref: row.try_get("base_ref")?,
    })
}

/// A completed, successful run.
fn demo_run(
    run_id: i64,
    workflow_id: i64,
    name: &str,
    head_sha: &str,
    started: DateTime<Utc>,
    now: DateTime<Utc>,
) -> CiRunInput {
    CiRunInput {
        run_id,
        attempt: 1,
        workflow_id: Some(workflow_id),
        workflow_name: name.to_owned(),
        head_branch: None,
        head_sha: head_sha.to_owned(),
        event: "pull_request".to_owned(),
        status: "completed".to_owned(),
        conclusion: Some("success".to_owned()),
        html_url: None,
        created_at: Some(started),
        run_started_at: Some(started),
        updated_at: Some(now),
        jobs_complete: true,
        fetched_at: now,
    }
}

/// A completed, successful job that waited 30 seconds.
fn demo_job(job_id: i64, name: &str, started: DateTime<Utc>, seconds: i64) -> CiJobInput {
    CiJobInput {
        job_id,
        workflow_id: Some(7001),
        event: "pull_request".to_owned(),
        name: name.to_owned(),
        status: "completed".to_owned(),
        conclusion: Some("success".to_owned()),
        runner_profile: normalize_runner_profile(&["ubuntu-24.04".to_owned()]),
        html_url: None,
        created_at: Some(started - Duration::seconds(30)),
        queued_at: None,
        first_observed_at: started,
        started_at: Some(started),
        completed_at: Some(started + Duration::seconds(seconds)),
        steps: Vec::new(),
    }
}

async fn demo_save_run(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    pr: &DemoCiPr,
    mut run: CiRunInput,
    mut jobs: Vec<CiJobInput>,
) -> anyhow::Result<()> {
    let url = format!(
        "https://github.com/{}/actions/runs/{}",
        pr.full_name, run.run_id
    );
    for job in &mut jobs {
        job.html_url = Some(format!("{url}/job/{}", job.job_id));
    }
    run.html_url = Some(url);
    let saved = crate::storage::upsert_ci_run_and_jobs_guarded(
        pool,
        account_id,
        generation,
        &pr.repo_id,
        &run,
        &jobs,
    )
    .await?;
    anyhow::ensure!(saved, "demo connection changed while seeding CI timings");
    Ok(())
}

async fn demo_link_check(
    pool: &SqlitePool,
    account_id: &str,
    pr: &DemoCiPr,
    head_sha: &str,
    run_id: i64,
    job_id: i64,
) -> anyhow::Result<()> {
    let url = format!(
        "https://github.com/{}/actions/runs/{run_id}/job/{job_id}",
        pr.full_name
    );
    sqlx::query(
        "UPDATE check_runs SET details_url = ?4
         WHERE account_id = ?1 AND pr_id = ?2 AND head_sha = ?3 AND name = 'build'",
    )
    .bind(account_id)
    .bind(pr.id)
    .bind(head_sha)
    .bind(url)
    .execute(pool)
    .await?;
    Ok(())
}

async fn demo_ci_baseline(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    pr: &DemoCiPr,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let history = [
        (1_i64, 300_i64, "success"),
        (2, 320, "success"),
        (3, 340, "success"),
        (4, 360, "success"),
        (5, 200, "failure"),
        (6, 90, "cancelled"),
    ];
    for (n, seconds, conclusion) in history {
        let run_id = 9_000_000 + n;
        let job_id = 9_100_000 + n * 10;
        let started = now - Duration::days(n * 3);
        let sha = format!("{run_id:040x}");
        let mut run = demo_run(run_id, 7001, "CI", &sha, started, now);
        run.conclusion = Some(conclusion.to_owned());
        let mut test = demo_job(job_id, "test (ubuntu-24.04)", started, seconds);
        test.conclusion = Some(conclusion.to_owned());
        let mut jobs = vec![test];
        if conclusion == "success" {
            jobs.push(demo_job(
                job_id + 1,
                "build (ubuntu-24.04)",
                started,
                seconds,
            ));
        }
        if n == 1 {
            let mut mac = demo_job(job_id + 2, "build (macos-15)", started, 400);
            mac.runner_profile = normalize_runner_profile(&["macos-15".to_owned()]);
            jobs.push(mac);
        }
        demo_save_run(pool, account_id, generation, pr, run, jobs).await?;
    }
    Ok(())
}

fn demo_active_jobs(now: DateTime<Utc>) -> Vec<CiJobInput> {
    let ago = |seconds: i64| now - Duration::seconds(seconds);
    let step = |number: i64, name: &str, from: i64, to: Option<i64>| CiStepRecord {
        name: name.to_owned(),
        number,
        status: if to.is_some() {
            "completed"
        } else {
            "in_progress"
        }
        .to_owned(),
        conclusion: to.map(|_| "success".to_owned()),
        started_at: Some(ago(from)),
        completed_at: to.map(ago),
    };
    let mut test = demo_job(9_101_002, "test (ubuntu-24.04)", ago(720), 0);
    "in_progress".clone_into(&mut test.status);
    test.conclusion = None;
    test.completed_at = None;
    test.steps = vec![
        step(1, "Set up job", 720, Some(700)),
        step(2, "cargo test", 700, None),
    ];
    let mut deploy = demo_job(9_101_003, "deploy-preview", ago(540), 0);
    "waiting".clone_into(&mut deploy.status);
    deploy.conclusion = None;
    deploy.runner_profile = String::new();
    deploy.started_at = None;
    deploy.completed_at = None;
    let mut docs = demo_job(9_101_004, "docs", ago(890), 0);
    docs.conclusion = Some("skipped".to_owned());
    docs.runner_profile = String::new();
    docs.started_at = None;
    let mut mac = demo_job(9_101_006, "build (macos-15)", ago(860), 410);
    mac.runner_profile = normalize_runner_profile(&["macos-15".to_owned()]);
    vec![
        demo_job(9_101_001, "build (ubuntu-24.04)", ago(870), 330),
        test,
        deploy,
        docs,
        mac,
    ]
}

async fn demo_ci_active(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    pr: &DemoCiPr,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let started = now - Duration::minutes(15);
    let mut run = demo_run(9_001_001, 7001, "CI", &pr.head_sha, started, now);
    "in_progress".clone_into(&mut run.status);
    run.conclusion = None;
    demo_save_run(pool, account_id, generation, pr, run, demo_active_jobs(now)).await?;

    // No run start and no job timestamps: the wait is measured from first observation.
    let observed = now - Duration::minutes(4);
    let mut queued = demo_run(
        9_001_002,
        7002,
        "Release dry run",
        &pr.head_sha,
        observed,
        now,
    );
    "queued".clone_into(&mut queued.status);
    queued.conclusion = None;
    queued.run_started_at = None;
    let mut package = demo_job(9_101_005, "package", observed, 0);
    package.workflow_id = Some(7002);
    "queued".clone_into(&mut package.status);
    package.conclusion = None;
    package.created_at = None;
    package.started_at = None;
    package.completed_at = None;
    demo_save_run(pool, account_id, generation, pr, queued, vec![package]).await?;
    demo_ci_merge_group(pool, account_id, generation, pr, now).await?;
    demo_link_check(pool, account_id, pr, &pr.head_sha, 9_001_001, 9_101_001).await
}

/// One finished merge queue run of the same pull request.
async fn demo_ci_merge_group(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    pr: &DemoCiPr,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let started = now - Duration::minutes(10);
    let merge_sha = format!("{:040x}", 9_001_003_i64);
    let mut run = demo_run(9_001_003, 7003, "Merge Queue CI", &merge_sha, started, now);
    "merge_group".clone_into(&mut run.event);
    run.head_branch = Some(format!(
        "gh-readonly-queue/{}/pr-{}-abc1234",
        pr.base_ref, pr.number
    ));
    let mut check = demo_job(9_101_301, "merge-check", started, 180);
    check.workflow_id = Some(7003);
    demo_save_run(pool, account_id, generation, pr, run, vec![check]).await
}

async fn demo_ci_reruns(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    pr: &DemoCiPr,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let old_sha: String = sqlx::query(
        "SELECT head_sha FROM check_runs
         WHERE account_id = ?1 AND pr_id = ?2 AND head_sha <> ?3 AND conclusion = 'success'",
    )
    .bind(account_id)
    .bind(pr.id)
    .bind(pr.head_sha.as_str())
    .fetch_one(pool)
    .await?
    .try_get("head_sha")?;

    // (run, attempt, job, workflow, name, sha, minutes ago, conclusion)
    let runs = [
        (
            9_006_001_i64,
            1_i64,
            9_106_001_i64,
            7006_i64,
            "CI",
            &pr.head_sha,
            80_i64,
            "failure",
        ),
        (
            9_006_001,
            2,
            9_106_002,
            7006,
            "CI",
            &pr.head_sha,
            40,
            "failure",
        ),
        (
            9_006_002,
            1,
            9_106_003,
            7007,
            "Security",
            &pr.head_sha,
            75,
            "success",
        ),
        (
            9_006_000, 1, 9_106_000, 7006, "CI", &old_sha, 300, "success",
        ),
    ];
    for (run_id, attempt, job_id, workflow_id, name, sha, minutes, conclusion) in runs {
        let started = now - Duration::minutes(minutes);
        let mut run = demo_run(run_id, workflow_id, name, sha, started, now);
        run.attempt = attempt;
        run.conclusion = Some(conclusion.to_owned());
        let job_name = if name == "Security" { "audit" } else { "build" };
        let mut job = demo_job(job_id, job_name, started, 240);
        job.workflow_id = Some(workflow_id);
        job.conclusion = Some(conclusion.to_owned());
        demo_save_run(pool, account_id, generation, pr, run, vec![job]).await?;
    }
    demo_link_check(pool, account_id, pr, &pr.head_sha, 9_006_001, 9_106_002).await?;
    demo_link_check(pool, account_id, pr, &old_sha, 9_006_000, 9_106_000).await
}

async fn seed_demo_ci_timings(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let active = demo_ci_pr(pool, account_id, "PR_edge_01").await?;
    demo_ci_baseline(pool, account_id, generation, &active, now).await?;
    demo_ci_active(pool, account_id, generation, &active, now).await?;
    let rerun = demo_ci_pr(pool, account_id, "PR_edge_06").await?;
    demo_ci_reruns(pool, account_id, generation, &rerun, now).await?;
    for pr in [active, rerun] {
        crate::storage::upsert_pr_ci_fetch_state_guarded(
            pool,
            account_id,
            generation,
            pr.id,
            Some(&pr.head_sha),
            CiFetchState::Fresh,
            None,
            Some(now),
            now,
        )
        .await?;
    }
    Ok(())
}

/// One open three-layer native stack of a single repository, with a closed middle layer, so the
/// demo shows both a native dependency and a closed-parent dependency.
async fn seed_demo_native_stacks(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    type StackCandidate = (String, i64, String, Option<String>, Option<String>);
    let candidates: Vec<StackCandidate> = sqlx::query_as::<_, StackCandidate>(
        "SELECT id, number, base_repo_id, head_ref, head_sha FROM pull_requests
              WHERE account_id = ?1 AND number > 100 AND state = 'open'
                AND COALESCE(review_decision, '') != 'APPROVED'
              ORDER BY base_repo_id, number
              LIMIT 10",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await?;
    // Two open, unreviewed PRs of one repository make a stack; anything less is skipped.
    let pair = match candidates.windows(2).find(|pair| pair[0].2 == pair[1].2) {
        Some(pair) => (pair[0].clone(), pair[1].clone()),
        None => return Ok(()),
    };
    let (first_id, first_number, base_repo_id, first_head_ref, first_head_sha) = pair.0;
    let (second_id, second_number, _second_repo, second_head_ref, second_head_sha) = pair.1;
    // The closed middle layer needs a number that cannot collide with a real PR of this repo.
    let free_number: Option<i64> = sqlx::query_scalar(
        "SELECT MAX(number) + 1 FROM pull_requests WHERE account_id = ?1 AND base_repo_id = ?2",
    )
    .bind(account_id)
    .bind(&base_repo_id)
    .fetch_one(pool)
    .await?;
    let middle_number = free_number.unwrap_or_else(|| first_number.max(second_number) + 1);
    // The demo stack rewrites the base branches so trunk and closed middle layer are described by
    // the stack itself, not by a branch heuristic.
    for (pr_id, base_ref) in [
        (first_id.as_str(), "release/1.x"),
        (second_id.as_str(), "stack/middle-closed"),
    ] {
        sqlx::query("UPDATE pull_requests SET base_ref = ?3 WHERE account_id = ?1 AND id = ?2")
            .bind(account_id)
            .bind(pr_id)
            .bind(base_ref)
            .execute(pool)
            .await?;
    }
    let stack = crate::github::NativeStack {
        id: "S_demo_release_1".to_string(),
        number: 1,
        trunk_ref: "release/1.x".to_string(),
        is_open: true,
        entries: vec![
            crate::github::NativeStackEntry {
                position: 1,
                pr_number: first_number,
                state: "open".to_string(),
                draft: false,
                head_ref: first_head_ref,
                head_sha: first_head_sha,
            },
            crate::github::NativeStackEntry {
                position: 2,
                pr_number: middle_number,
                state: "closed".to_string(),
                draft: false,
                head_ref: Some("stack/middle-closed".to_string()),
                head_sha: None,
            },
            crate::github::NativeStackEntry {
                position: 3,
                pr_number: second_number,
                state: "open".to_string(),
                draft: false,
                head_ref: second_head_ref,
                head_sha: second_head_sha,
            },
        ],
    };
    crate::storage::replace_repo_stacks_guarded(
        pool,
        account_id,
        generation,
        &base_repo_id,
        &[stack],
        &format!("repo_stacks:{base_repo_id}"),
        None,
        true,
        now,
    )
    .await?;
    Ok(())
}

/// A second account with private data, including a PR ID that collides with the first one.
pub async fn seed_second_account_isolation_fixture(
    pool: &SqlitePool,
    second_account_id: &str,
) -> anyhow::Result<()> {
    let now = DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap_or_else(Utc::now);
    let mut rng = Rng(SEED ^ 0xABCD);
    let mut batch = Batch::default();
    let repo = Repo {
        owner: "secret-org".into(),
        name: "private-vault".into(),
        permission: RepoPermission::Admin,
        archived: false,
        write_opt_in: false,
        manual: None,
    };
    batch.repo(&repo, now);
    for (number, id) in [(1, "PR_secret_01"), (2, "PR_edge_01")] {
        let pr = template(
            id,
            &repo.full_name(),
            number,
            "SECRET second account data",
            &mut rng,
            now,
        );
        batch.pr(&pr, &mut rng, now);
    }
    let mut tx = pool.begin().await?;
    insert_account(&mut tx, second_account_id, "other-dev", now).await?;
    batch.flush(&mut tx, second_account_id).await?;
    tx.commit().await?;
    Ok(())
}

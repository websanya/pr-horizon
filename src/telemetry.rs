//! Logging setup and low-cardinality metrics.
//!
//! Every label value comes from a closed enum, so private data cannot reach a label.

use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use prometheus_client::encoding::{EncodeLabelSet, EncodeLabelValue, LabelValueEncoder};
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::histogram::Histogram;
use prometheus_client::registry::Registry;
use tracing_subscriber::EnvFilter;

/// Initializes the global subscriber. Logs go to stderr.
///
/// Dependency targets that can print URLs or SQL at debug level are capped at `warn`.
pub fn init_tracing(log_format: &str) -> Result<()> {
    let mut filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    for directive in ["sqlx=warn", "reqwest=warn", "hyper=warn", "hyper_util=warn"] {
        filter = filter.add_directive(directive.parse().context("invalid log directive")?);
    }
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr);
    let result = match log_format {
        "text" => builder.try_init(),
        "json" => builder.json().try_init(),
        _ => bail!("unsupported log format, expected 'text' or 'json'"),
    };
    result.map_err(|error| anyhow!("failed to initialize logging: {error}"))
}

macro_rules! label_enum {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }
        }

        impl EncodeLabelValue for $name {
            fn encode(&self, encoder: &mut LabelValueEncoder<'_>) -> Result<(), std::fmt::Error> {
                encoder.write_str(self.as_str())
            }
        }
    };
}

label_enum!(RouteLabel {
    IssuesList => "issues_list",
    IssueDetail => "issue_detail",
    PrsList => "prs_list",
    PrDetail => "pr_detail",
    PrTimeline => "pr_timeline",
    PrChecks => "pr_checks",
    Analytics => "analytics",
    Scopes => "scopes",
    Me => "me",
    Sync => "sync",
    Preferences => "preferences",
    Auth => "auth",
    Other => "other",
});

label_enum!(StatusClass {
    Success => "2xx",
    ClientError => "4xx",
    ServerError => "5xx",
});

label_enum!(SyncOutcome {
    Ok => "ok",
    Partial => "partial",
    Error => "error",
    Demo => "demo",
});

label_enum!(ReportedPointsKind {
    Total => "total",
    History => "history",
});

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct ReportedPointsLabels {
    kind: ReportedPointsKind,
}

label_enum!(SpikeKind {
    Graphql => "graphql",
    RestRepos => "rest_repos",
    RestArtifacts => "rest_artifacts",
});

label_enum!(SpikeOutcome {
    Ok => "ok",
    RateLimited => "rate_limited",
    Error => "error",
});

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct RequestLabels {
    route: RouteLabel,
    status_class: StatusClass,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct RouteLabels {
    route: RouteLabel,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct SyncLabels {
    outcome: SyncOutcome,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct SpikeLabels {
    kind: SpikeKind,
    outcome: SpikeOutcome,
}

fn duration_histogram() -> Histogram {
    Histogram::new([
        0.005, 0.01, 0.025, 0.05, 0.1, 0.15, 0.25, 0.5, 1.0, 2.5, 5.0, 15.0,
    ])
}

/// Application metrics backed by one registry.
#[derive(Debug)]
pub struct AppMetrics {
    registry: Registry,
    http_requests: Family<RequestLabels, Counter>,
    http_duration: Family<RouteLabels, Histogram>,
    sync_runs: Family<SyncLabels, Counter>,
    graphql_reported_points: Family<ReportedPointsLabels, Counter>,
    spike_requests: Family<SpikeLabels, Counter>,
}

impl Default for AppMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl AppMetrics {
    #[must_use]
    pub fn new() -> Self {
        let mut registry = Registry::default();
        let http_requests = Family::<RequestLabels, Counter>::default();
        let http_duration =
            Family::<RouteLabels, Histogram>::new_with_constructor(duration_histogram);
        let sync_runs = Family::<SyncLabels, Counter>::default();
        let graphql_reported_points = Family::<ReportedPointsLabels, Counter>::default();
        registry.register(
            "github_graphql_reported_points",
            "GraphQL points reported by GitHub rate limit payloads",
            graphql_reported_points.clone(),
        );
        let spike_requests = Family::<SpikeLabels, Counter>::default();

        registry.register(
            "http_requests",
            "HTTP requests served",
            http_requests.clone(),
        );
        registry.register(
            "http_request_duration_seconds",
            "HTTP request duration in seconds",
            http_duration.clone(),
        );
        registry.register("sync_runs", "Synchronization runs", sync_runs.clone());
        registry.register(
            "github_spike_requests",
            "GitHub contract probe requests",
            spike_requests.clone(),
        );

        Self {
            registry,
            http_requests,
            http_duration,
            sync_runs,
            graphql_reported_points,
            spike_requests,
        }
    }

    pub fn record_http(&self, route: RouteLabel, status: u16, elapsed: Duration) {
        let status_class = match status {
            500.. => StatusClass::ServerError,
            400..=499 => StatusClass::ClientError,
            _ => StatusClass::Success,
        };
        self.http_requests
            .get_or_create(&RequestLabels {
                route,
                status_class,
            })
            .inc();
        self.http_duration
            .get_or_create(&RouteLabels { route })
            .observe(elapsed.as_secs_f64());
    }

    pub fn record_graphql_reported_points(&self, kind: ReportedPointsKind, points: u64) {
        self.graphql_reported_points
            .get_or_create(&ReportedPointsLabels { kind })
            .inc_by(points);
    }

    pub fn record_sync(&self, outcome: SyncOutcome) {
        self.sync_runs.get_or_create(&SyncLabels { outcome }).inc();
    }

    pub fn record_spike(&self, kind: SpikeKind, outcome: SpikeOutcome) {
        self.spike_requests
            .get_or_create(&SpikeLabels { kind, outcome })
            .inc();
    }

    /// Encodes all metrics in the text exposition format.
    pub fn encode_metrics(&self) -> Result<String> {
        let mut output = String::new();
        prometheus_client::encoding::text::encode(&mut output, &self.registry)
            .context("failed to encode metrics")?;
        Ok(output)
    }
}

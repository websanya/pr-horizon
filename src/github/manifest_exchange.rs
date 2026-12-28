//! Convert a single-use registration code without a user token.
use super::{GitHubClient, GitHubError, endpoint, parse_json, read_token_body};
use crate::manifest::{Registration, permissions};
use reqwest::{StatusCode, header};
use serde::Deserialize;
use serde_json::Value;
use zeroize::{Zeroize, ZeroizeOnDrop};

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
struct Conversion {
    client_id: String,
    client_secret: String,
    slug: String,
    #[zeroize(skip)]
    permissions: Value,
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 100
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl GitHubClient {
    pub(crate) fn supports_manifest(&self) -> bool {
        let api = self.config.api_base_url.trim_end_matches('/');
        let web = self.config.oauth_base_url.trim_end_matches('/');
        // Only GitHub.com and the local integration test server speak this flow.
        (api == "https://api.github.com" && web == "https://github.com")
            || (api == web && api.starts_with("http://127.0.0.1:"))
    }

    pub(crate) async fn convert_manifest(
        &self,
        code: &str,
        origin: &str,
    ) -> Result<Registration, GitHubError> {
        if !self.supports_manifest()
            || code.is_empty()
            || code.len() > 128
            || !code.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(GitHubError::BadUrl);
        }
        let url = endpoint(
            &self.config.api_base_url,
            &["app-manifests", code, "conversions"],
        )?;
        let response = self
            .http
            .post(url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2026-03-10")
            .send()
            .await?;
        if response.status() != StatusCode::CREATED {
            return Err(GitHubError::Status(response.status().as_u16()));
        }
        // Never deserialize the private key or the webhook secret.
        let body = read_token_body(response).await?;
        let mut data: Conversion = parse_json(&body)?;
        if data.permissions != permissions()
            || !valid_slug(&data.slug)
            || data.client_id.trim().is_empty()
            || data.client_secret.trim().is_empty()
        {
            return Err(GitHubError::Schema);
        }
        Ok(Registration {
            client_id: std::mem::take(&mut data.client_id),
            client_secret: std::mem::take(&mut data.client_secret),
            slug: std::mem::take(&mut data.slug),
            origin: origin.to_owned(),
        })
    }
}

use std::collections::HashMap;

use anyhow::{Context, Result};
use reqwest::blocking::Client;
use serde::Deserialize;
use tracing::debug;

/// GitHub REST API client with per-repo tag and SHA caching.
pub struct GitHubApi {
    client: Client,
    tags_cache: HashMap<String, Vec<String>>,
    sha_cache: HashMap<String, String>,
}

#[derive(Deserialize)]
struct TagItem {
    name: String,
}

#[derive(Deserialize)]
struct CommitResponse {
    sha: String,
}

impl GitHubApi {
    pub fn new() -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static(concat!(
                "act-up/",
                env!("CARGO_PKG_VERSION")
            )),
        );
        if let Ok(token) = std::env::var("GITHUB_TOKEN") {
            headers.insert(
                reqwest::header::AUTHORIZATION,
                reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
                    .context("invalid GITHUB_TOKEN")?,
            );
        }
        let client = Client::builder()
            .default_headers(headers)
            .http1_only()
            .build()
            .context("failed to build HTTP client")?;

        Ok(Self {
            client,
            tags_cache: HashMap::new(),
            sha_cache: HashMap::new(),
        })
    }

    /// List tag names for a repo, cached per `owner/repo`.
    pub fn list_tags(&mut self, owner: &str, repo: &str) -> Result<&Vec<String>> {
        let key = format!("{owner}/{repo}");
        if !self.tags_cache.contains_key(&key) {
            let tags = self.fetch_tags(owner, repo)?;
            self.tags_cache.insert(key.clone(), tags);
        }
        Ok(&self.tags_cache[&key])
    }

    /// Resolve a ref (tag/branch) to its commit SHA, cached per `(owner/repo, ref)`.
    pub fn resolve_sha(&mut self, owner: &str, repo: &str, ref_name: &str) -> Result<String> {
        let key = format!("{owner}/{repo}@{ref_name}");
        if let Some(sha) = self.sha_cache.get(&key) {
            return Ok(sha.clone());
        }
        let sha = self.fetch_sha(owner, repo, ref_name)?;
        self.sha_cache.insert(key, sha.clone());
        Ok(sha)
    }

    fn fetch_tags(&self, owner: &str, repo: &str) -> Result<Vec<String>> {
        const PAGE_SIZE: usize = 100;
        let mut tags = Vec::new();
        for page in 1.. {
            let url = format!(
                "https://api.github.com/repos/{owner}/{repo}/tags?per_page={PAGE_SIZE}&page={page}"
            );
            debug!(owner, repo, page, "fetching tags");
            let resp = self
                .client
                .get(&url)
                .send()
                .with_context(|| format!("failed to list tags for {owner}/{repo}"))?
                .error_for_status()
                .with_context(|| format!("API error listing tags for {owner}/{repo}"))?;
            let items: Vec<TagItem> = resp
                .json()
                .with_context(|| format!("failed to parse tag list for {owner}/{repo}"))?;
            let last_page = items.len() < PAGE_SIZE;
            tags.extend(items.into_iter().map(|t| t.name));
            if last_page {
                break;
            }
        }
        Ok(tags)
    }

    fn fetch_sha(&self, owner: &str, repo: &str, ref_name: &str) -> Result<String> {
        let url = format!("https://api.github.com/repos/{owner}/{repo}/commits/{ref_name}");
        debug!(owner, repo, ref_name, "resolving SHA");
        let resp = self
            .client
            .get(&url)
            .send()
            .with_context(|| format!("failed to resolve {owner}/{repo}@{ref_name}"))?
            .error_for_status()
            .with_context(|| format!("API error for {owner}/{repo}@{ref_name}"))?;
        let payload: CommitResponse = resp
            .json()
            .with_context(|| format!("failed parsing commit for {owner}/{repo}@{ref_name}"))?;
        Ok(payload.sha)
    }
}

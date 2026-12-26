use std::collections::HashMap;
use std::fmt;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::header::{AUTHORIZATION, HeaderValue, RETRY_AFTER};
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

#[derive(Debug)]
pub struct RateLimitExceeded;

impl fmt::Display for RateLimitExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GitHub API rate limit exceeded. If you trust this environment, use -u to authenticate with `gh auth token`.")
    }
}

impl std::error::Error for RateLimitExceeded {}

impl GitHubApi {
    pub fn new(use_gh_cli_token: bool) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static(concat!(
                "act-up/",
                env!("CARGO_PKG_VERSION")
            )),
        );
        let token = if use_gh_cli_token {
            Some((gh_cli_token()?, "`gh auth token`"))
        } else {
            std::env::var("GITHUB_TOKEN")
                .ok()
                .map(|token| (token, "GITHUB_TOKEN"))
        };
        if let Some((token, source)) = token {
            let mut header = HeaderValue::from_str(&format!("Bearer {token}"))
                .with_context(|| format!("invalid token from {source}"))?;
            header.set_sensitive(true);
            headers.insert(AUTHORIZATION, header);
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
                .with_context(|| format!("failed to list tags for {owner}/{repo}"))?;
            let resp = check_response(resp)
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
            .with_context(|| format!("failed to resolve {owner}/{repo}@{ref_name}"))?;
        let resp = check_response(resp)
            .with_context(|| format!("API error for {owner}/{repo}@{ref_name}"))?;
        let payload: CommitResponse = resp
            .json()
            .with_context(|| format!("failed parsing commit for {owner}/{repo}@{ref_name}"))?;
        Ok(payload.sha)
    }
}

fn gh_cli_token() -> Result<String> {
    let output = Command::new("gh")
        .args(["auth", "token", "--hostname", "github.com"])
        .output()
        .context("could not run `gh auth token`; ensure the GitHub CLI is installed")?;
    ensure!(
        output.status.success(),
        "`gh auth token` failed ({}); check your login with `gh auth status --hostname github.com`",
        output.status
    );
    let token = std::str::from_utf8(&output.stdout)
        .context("`gh auth token` returned invalid UTF-8")?
        .trim();
    ensure!(!token.is_empty(), "`gh auth token` returned no token");
    ensure!(
        !token.chars().any(char::is_whitespace),
        "`gh auth token` returned an invalid token"
    );
    Ok(token.to_owned())
}

fn check_response(response: Response) -> Result<Response> {
    let Err(status_error) = response.error_for_status_ref() else {
        return Ok(response);
    };
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        return Err(RateLimitExceeded.into());
    }
    if response.status() == StatusCode::FORBIDDEN
        && (response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|value| value == "0")
            || response.headers().contains_key(RETRY_AFTER)
            || response
                .text()
                .is_ok_and(|body| body.to_ascii_lowercase().contains("rate limit")))
    {
        return Err(RateLimitExceeded.into());
    }
    Err(status_error.into())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn distinguishes_rate_limits_from_other_http_errors() {
        for (status, headers, body, rate_limited) in [
            ("403 Forbidden", "x-ratelimit-remaining: 0\r\n", "", true),
            ("403 Forbidden", "retry-after: 30\r\n", "", true),
            ("403 Forbidden", "", "API rate limit exceeded", true),
            ("429 Too Many Requests", "", "", true),
            ("403 Forbidden", "", "Resource not accessible", false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = BufReader::new(&mut stream);
                let mut line = String::new();
                while request.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                    line.clear();
                }
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
            let response = Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(url)
                .send()
                .unwrap();
            let error = check_response(response).unwrap_err();
            assert_eq!(
                error.is::<RateLimitExceeded>(),
                rate_limited,
                "{status} {headers} {body}"
            );
            server.join().unwrap();
        }
    }
}

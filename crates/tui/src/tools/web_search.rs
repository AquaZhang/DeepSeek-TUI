//! Web search tool backed by configurable DuckDuckGo/Bing HTML results.
//!
//! This is the primary web search surface for agents. For browsing workflows
//! (page open, click, screenshot) use a direct URL approach instead.

use super::spec::{
    ApprovalRequirement, ToolCapability, ToolContext, ToolError, ToolResult, ToolSpec, optional_u64,
};
use crate::config::WebSearchBackend;
use crate::network_policy::{Decision, NetworkPolicyDecider};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::Duration;

const DUCKDUCKGO_HOST: &str = "html.duckduckgo.com";
const BING_HOST: &str = "www.bing.com";
const EXA_HOST: &str = "api.exa.ai";
const EXA_API_KEY_ENV: &str = "EXA_API_KEY";

/// Returns `Ok(())` if the policy allows the call, or a `ToolError` otherwise.
/// Falls through silently when no policy is attached (back-compat).
fn check_policy(decider: Option<&NetworkPolicyDecider>, host: &str) -> Result<(), ToolError> {
    let Some(decider) = decider else {
        return Ok(());
    };
    match decider.evaluate(host, "web_search") {
        Decision::Allow => Ok(()),
        Decision::Deny => Err(ToolError::permission_denied(format!(
            "web search to '{host}' blocked by network policy"
        ))),
        Decision::Prompt => Err(ToolError::permission_denied(format!(
            "web search to '{host}' requires approval; \
             re-run after `/network allow {host}` or set network.default = \"allow\" in config"
        ))),
    }
}

// Cached regex patterns for HTML parsing
static TITLE_RE: OnceLock<Regex> = OnceLock::new();
static SNIPPET_RE: OnceLock<Regex> = OnceLock::new();
static TAG_RE: OnceLock<Regex> = OnceLock::new();
static BING_RESULT_RE: OnceLock<Regex> = OnceLock::new();
static BING_TITLE_RE: OnceLock<Regex> = OnceLock::new();
static BING_SNIPPET_RE: OnceLock<Regex> = OnceLock::new();

fn get_title_re() -> &'static Regex {
    TITLE_RE.get_or_init(|| {
        Regex::new(r#"<a[^>]*class=\"result__a\"[^>]*href=\"([^\"]+)\"[^>]*>(.*?)</a>"#)
            .expect("title regex pattern is valid")
    })
}

fn get_snippet_re() -> &'static Regex {
    SNIPPET_RE.get_or_init(|| {
        Regex::new(
            r#"<a[^>]*class=\"result__snippet\"[^>]*>(.*?)</a>|<div[^>]*class=\"result__snippet\"[^>]*>(.*?)</div>"#,
        )
        .expect("snippet regex pattern is valid")
    })
}

fn get_tag_re() -> &'static Regex {
    TAG_RE.get_or_init(|| Regex::new(r"<[^>]+>").expect("tag regex pattern is valid"))
}

fn get_bing_result_re() -> &'static Regex {
    BING_RESULT_RE.get_or_init(|| {
        Regex::new(r#"(?is)<li[^>]*class=\"[^\"]*\bb_algo\b[^\"]*\"[^>]*>(.*?)</li>"#)
            .expect("bing result regex pattern is valid")
    })
}

fn get_bing_title_re() -> &'static Regex {
    BING_TITLE_RE.get_or_init(|| {
        Regex::new(r#"(?is)<h2[^>]*>.*?<a[^>]*href=\"([^\"]+)\"[^>]*>(.*?)</a>"#)
            .expect("bing title regex pattern is valid")
    })
}

fn get_bing_snippet_re() -> &'static Regex {
    BING_SNIPPET_RE.get_or_init(|| {
        Regex::new(r#"(?is)<div[^>]*class=\"[^\"]*\bb_caption\b[^\"]*\"[^>]*>.*?<p[^>]*>(.*?)</p>"#)
            .expect("bing snippet regex pattern is valid")
    })
}

const DEFAULT_MAX_RESULTS: usize = 5;
const MAX_RESULTS: usize = 10;
const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";

#[derive(Debug, Clone, Serialize)]
struct WebSearchEntry {
    title: String,
    url: String,
    snippet: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct WebSearchResponse {
    query: String,
    source: String,
    count: usize,
    message: String,
    results: Vec<WebSearchEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchProvider {
    Exa,
    DuckDuckGo,
    Bing,
}

impl SearchProvider {
    fn source(self) -> &'static str {
        match self {
            Self::Exa => "exa",
            Self::DuckDuckGo => "duckduckgo",
            Self::Bing => "bing",
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::Exa => "Exa",
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Bing => "Bing",
        }
    }
}

#[derive(Debug, Clone)]
struct SearchAttempt {
    provider: SearchProvider,
    results: Vec<WebSearchEntry>,
    duckduckgo_challenge: bool,
}

#[derive(Debug, Clone)]
struct SearchSuccess {
    source: SearchProvider,
    results: Vec<WebSearchEntry>,
    warnings: Vec<String>,
}

const AUTO_PRIORITY: &[SearchProvider] = &[SearchProvider::DuckDuckGo, SearchProvider::Bing];
const DUCKDUCKGO_PRIORITY: &[SearchProvider] = &[SearchProvider::DuckDuckGo];
const BING_PRIORITY: &[SearchProvider] = &[SearchProvider::Bing, SearchProvider::DuckDuckGo];

#[derive(Debug, Clone, Copy)]
struct SearchEndpoints<'a> {
    duckduckgo_base_url: &'a str,
    bing_base_url: &'a str,
    exa_base_url: &'a str,
}

impl Default for SearchEndpoints<'static> {
    fn default() -> Self {
        Self {
            duckduckgo_base_url: "https://html.duckduckgo.com",
            bing_base_url: "https://www.bing.com",
            exa_base_url: "https://api.exa.ai",
        }
    }
}

fn provider_priority(backend: WebSearchBackend, include_exa: bool) -> Vec<SearchProvider> {
    let base = match backend {
        WebSearchBackend::Auto => AUTO_PRIORITY,
        WebSearchBackend::DuckDuckGo => DUCKDUCKGO_PRIORITY,
        WebSearchBackend::Bing => BING_PRIORITY,
    };
    let mut providers = Vec::with_capacity(base.len() + usize::from(include_exa));
    if include_exa {
        providers.push(SearchProvider::Exa);
    }
    providers.extend_from_slice(base);
    providers
}

pub struct WebSearchTool {
    backend: WebSearchBackend,
    description: String,
}

impl Default for WebSearchTool {
    fn default() -> Self {
        Self::new(WebSearchBackend::Auto)
    }
}

impl WebSearchTool {
    #[must_use]
    pub fn new(backend: WebSearchBackend) -> Self {
        let exa_enabled = exa_api_key_from_env().is_some();
        Self {
            backend,
            description: description_for_backend(backend, exa_enabled),
        }
    }
}

fn description_for_backend(backend: WebSearchBackend, exa_enabled: bool) -> String {
    let backend_note = match backend {
        WebSearchBackend::Auto => "Active backend: auto (DuckDuckGo first, Bing fallback).",
        WebSearchBackend::DuckDuckGo => "Active backend: DuckDuckGo only.",
        WebSearchBackend::Bing => "Active backend: Bing first, DuckDuckGo fallback.",
    };
    let exa_note = if exa_enabled {
        " Exa API is active from EXA_API_KEY and runs before the configured backend chain."
    } else {
        " Set EXA_API_KEY to try Exa before the configured backend chain."
    };
    format!(
        "Search the web using Exa, DuckDuckGo, or Bing and return structured results with URLs and snippets. {backend_note}{exa_note}"
    )
}

#[async_trait]
impl ToolSpec for WebSearchTool {
    fn name(&self) -> &'static str {
        "web_search"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query. Compatibility aliases: q, or search_query[0].q."
                },
                "q": {
                    "type": "string",
                    "description": "Search query."
                },
                "search_query": {
                    "type": "array",
                    "description": "Array form for advanced queries: [{\"q\":\"...\", \"max_results\": 5}]",
                    "items": {
                        "type": "object",
                        "properties": {
                            "q": { "type": "string" },
                            "query": { "type": "string" },
                            "max_results": { "type": "integer" }
                        }
                    }
                },
                "max_results": {
                    "type": "integer",
                    "description": "Maximum number of results to return (default: 5, max: 10)"
                },
                "timeout_ms": {
                    "type": "integer",
                    "description": "Timeout in milliseconds (default: 15000, max: 60000)"
                }
            }
        })
    }

    fn capabilities(&self) -> Vec<ToolCapability> {
        vec![ToolCapability::ReadOnly, ToolCapability::Network]
    }

    fn approval_requirement(&self) -> ApprovalRequirement {
        ApprovalRequirement::Auto
    }

    async fn execute(&self, input: Value, context: &ToolContext) -> Result<ToolResult, ToolError> {
        let query = extract_search_query(&input)?;
        if query.is_empty() {
            return Err(ToolError::invalid_input("Query cannot be empty"));
        }
        let max_results =
            usize::try_from(optional_search_max_results(&input)).unwrap_or(DEFAULT_MAX_RESULTS);
        let max_results = max_results.clamp(1, MAX_RESULTS);
        let timeout_ms = optional_u64(&input, "timeout_ms", DEFAULT_TIMEOUT_MS).min(60_000);

        let decider = context.network_policy.as_ref();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(timeout_ms))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| {
                ToolError::execution_failed(format!("Failed to build HTTP client: {e}"))
            })?;

        let exa_api_key = exa_api_key_from_env();
        let providers = provider_priority(self.backend, exa_api_key.is_some());
        let search = run_provider_chain(
            &client,
            decider,
            &query,
            max_results,
            &providers,
            exa_api_key.as_deref(),
            SearchEndpoints::default(),
        )
        .await?;
        let message = if search.results.is_empty() {
            "No results found".to_string()
        } else if search.warnings.is_empty() {
            format!("Found {} result(s)", search.results.len())
        } else {
            format!(
                "Found {} result(s). {}",
                search.results.len(),
                search.warnings.join("; ")
            )
        };

        let response = WebSearchResponse {
            query,
            source: search.source.source().to_string(),
            count: search.results.len(),
            message,
            results: search.results,
        };

        ToolResult::json(&response).map_err(|e| ToolError::execution_failed(e.to_string()))
    }
}

fn exa_api_key_from_env() -> Option<String> {
    std::env::var(EXA_API_KEY_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn extract_search_query(input: &Value) -> Result<String, ToolError> {
    for key in ["query", "q"] {
        if let Some(value) = input.get(key) {
            let Some(query) = value.as_str() else {
                return Err(ToolError::invalid_input(format!(
                    "Field '{key}' must be a string"
                )));
            };
            let query = query.trim();
            if !query.is_empty() {
                return Ok(query.to_string());
            }
        }
    }

    for item in search_query_items(input) {
        for key in ["q", "query"] {
            if let Some(value) = item.get(key) {
                let Some(query) = value.as_str() else {
                    return Err(ToolError::invalid_input(format!(
                        "Field 'search_query[].{key}' must be a string"
                    )));
                };
                let query = query.trim();
                if !query.is_empty() {
                    return Ok(query.to_string());
                }
            }
        }
    }

    Err(ToolError::missing_field("query"))
}

fn optional_search_max_results(input: &Value) -> u64 {
    if let Some(value) = input.get("max_results").and_then(Value::as_u64) {
        return value;
    }
    search_query_items(input)
        .filter_map(|item| item.get("max_results").and_then(Value::as_u64))
        .next()
        .unwrap_or(DEFAULT_MAX_RESULTS as u64)
}

fn search_query_items(input: &Value) -> impl Iterator<Item = &Value> {
    input
        .get("search_query")
        .and_then(Value::as_array)
        .into_iter()
        .flat_map(|items| items.iter())
}

async fn run_provider_chain(
    client: &reqwest::Client,
    decider: Option<&NetworkPolicyDecider>,
    query: &str,
    max_results: usize,
    providers: &[SearchProvider],
    exa_api_key: Option<&str>,
    endpoints: SearchEndpoints<'_>,
) -> Result<SearchSuccess, ToolError> {
    let mut warnings = Vec::new();
    let mut final_results = Vec::new();
    let mut final_source = providers
        .first()
        .copied()
        .unwrap_or(SearchProvider::DuckDuckGo);
    let mut saw_duckduckgo_challenge = false;

    for (idx, provider) in providers.iter().copied().enumerate() {
        let attempt = match run_search_provider(
            client,
            decider,
            provider,
            query,
            max_results,
            exa_api_key,
            endpoints,
        )
        .await
        {
            Ok(attempt) => attempt,
            Err(err) if provider == SearchProvider::Exa && idx + 1 < providers.len() => {
                warnings.push(format!(
                    "Exa failed: {err}; used {} fallback",
                    providers[idx + 1].display_name()
                ));
                continue;
            }
            Err(err) => return Err(err),
        };
        if !attempt.results.is_empty() {
            final_source = attempt.provider;
            final_results = attempt.results;
            break;
        }

        if attempt.duckduckgo_challenge {
            saw_duckduckgo_challenge = true;
        }
        if idx + 1 < providers.len() {
            warnings.push(if attempt.duckduckgo_challenge {
                format!(
                    "{} returned a bot challenge; used {} fallback",
                    attempt.provider.display_name(),
                    providers[idx + 1].display_name()
                )
            } else {
                format!(
                    "{} returned no parseable results; used {} fallback",
                    attempt.provider.display_name(),
                    providers[idx + 1].display_name()
                )
            });
        }
    }

    if final_results.is_empty()
        && saw_duckduckgo_challenge
        && providers.contains(&SearchProvider::Bing)
    {
        return Err(ToolError::execution_failed(
            "DuckDuckGo returned a bot challenge and fallback returned no results",
        ));
    }

    Ok(SearchSuccess {
        source: final_source,
        results: final_results,
        warnings,
    })
}

async fn run_search_provider(
    client: &reqwest::Client,
    decider: Option<&NetworkPolicyDecider>,
    provider: SearchProvider,
    query: &str,
    max_results: usize,
    exa_api_key: Option<&str>,
    endpoints: SearchEndpoints<'_>,
) -> Result<SearchAttempt, ToolError> {
    match provider {
        SearchProvider::Exa => {
            let api_key = exa_api_key.ok_or_else(|| {
                ToolError::execution_failed("EXA_API_KEY is required for Exa search")
            })?;
            run_exa_search(
                client,
                decider,
                query,
                max_results,
                api_key,
                endpoints.exa_base_url,
            )
            .await
        }
        SearchProvider::DuckDuckGo => {
            run_duckduckgo_search(
                client,
                decider,
                query,
                max_results,
                endpoints.duckduckgo_base_url,
            )
            .await
        }
        SearchProvider::Bing => {
            run_bing_search(client, decider, query, max_results, endpoints.bing_base_url).await
        }
    }
}

async fn run_duckduckgo_search(
    client: &reqwest::Client,
    decider: Option<&NetworkPolicyDecider>,
    query: &str,
    max_results: usize,
    base_url: &str,
) -> Result<SearchAttempt, ToolError> {
    check_policy(decider, DUCKDUCKGO_HOST)?;
    let encoded = url_encode(query);
    let url = format!("{}/html/?q={encoded}", base_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header("Accept-Language", "en-US,en;q=0.5")
        .send()
        .await
        .map_err(|e| ToolError::execution_failed(format!("Web search request failed: {e}")))?;

    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| ToolError::execution_failed(format!("Failed to read response: {e}")))?;

    if !status.is_success() {
        return Err(ToolError::execution_failed(format!(
            "Web search failed: HTTP {}",
            status.as_u16()
        )));
    }

    Ok(SearchAttempt {
        provider: SearchProvider::DuckDuckGo,
        results: parse_duckduckgo_results(&body, max_results),
        duckduckgo_challenge: is_duckduckgo_challenge(&body),
    })
}

#[derive(Debug, Deserialize)]
struct ExaSearchResponse {
    #[serde(default)]
    results: Vec<ExaSearchResult>,
}

#[derive(Debug, Deserialize)]
struct ExaSearchResult {
    #[serde(default)]
    title: Option<String>,
    url: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    highlights: Vec<String>,
}

async fn run_exa_search(
    client: &reqwest::Client,
    decider: Option<&NetworkPolicyDecider>,
    query: &str,
    max_results: usize,
    api_key: &str,
    base_url: &str,
) -> Result<SearchAttempt, ToolError> {
    check_policy(decider, EXA_HOST)?;
    let url = format!("{}/search", base_url.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("x-api-key", api_key)
        .json(&json!({
            "query": query,
            "numResults": max_results,
            "type": "auto",
        }))
        .send()
        .await
        .map_err(|e| ToolError::execution_failed(format!("Exa search request failed: {e}")))?;

    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| ToolError::execution_failed(format!("Failed to read Exa response: {e}")))?;

    if !status.is_success() {
        return Err(ToolError::execution_failed(format!(
            "Exa search failed: HTTP {}",
            status.as_u16()
        )));
    }

    let parsed: ExaSearchResponse = serde_json::from_str(&body).map_err(|e| {
        ToolError::execution_failed(format!("Failed to parse Exa search response: {e}"))
    })?;

    let results = parsed
        .results
        .into_iter()
        .take(max_results)
        .filter_map(exa_result_to_entry)
        .collect();

    Ok(SearchAttempt {
        provider: SearchProvider::Exa,
        results,
        duckduckgo_challenge: false,
    })
}

fn exa_result_to_entry(result: ExaSearchResult) -> Option<WebSearchEntry> {
    let url = result.url.trim().to_string();
    if url.is_empty() {
        return None;
    }
    let title = result
        .title
        .map(|title| normalize_text(&title))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| url.clone());
    let snippet = result
        .highlights
        .into_iter()
        .map(|highlight| normalize_text(&highlight))
        .find(|highlight| !highlight.is_empty())
        .or_else(|| result.text.map(|text| normalize_text(&text)))
        .or_else(|| result.summary.map(|summary| normalize_text(&summary)))
        .filter(|snippet| !snippet.is_empty());

    Some(WebSearchEntry {
        title,
        url,
        snippet,
    })
}

async fn run_bing_search(
    client: &reqwest::Client,
    decider: Option<&NetworkPolicyDecider>,
    query: &str,
    max_results: usize,
    base_url: &str,
) -> Result<SearchAttempt, ToolError> {
    check_policy(decider, BING_HOST)?;
    run_bing_search_with_base_url(client, query, max_results, base_url).await
}

async fn run_bing_search_with_base_url(
    client: &reqwest::Client,
    query: &str,
    max_results: usize,
    base_url: &str,
) -> Result<SearchAttempt, ToolError> {
    let encoded = url_encode(query);
    let url = format!("{}/search?q={encoded}", base_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header("Accept-Language", "en-US,en;q=0.9")
        .send()
        .await
        .map_err(|e| ToolError::execution_failed(format!("Bing fallback request failed: {e}")))?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| {
        ToolError::execution_failed(format!("Failed to read Bing fallback response: {e}"))
    })?;

    if !status.is_success() {
        return Err(ToolError::execution_failed(format!(
            "Bing fallback failed: HTTP {}",
            status.as_u16()
        )));
    }

    Ok(SearchAttempt {
        provider: SearchProvider::Bing,
        results: parse_bing_results(&body, max_results),
        duckduckgo_challenge: false,
    })
}

fn parse_duckduckgo_results(html: &str, max_results: usize) -> Vec<WebSearchEntry> {
    let title_re = get_title_re();
    let snippet_re = get_snippet_re();
    let snippets: Vec<String> = snippet_re
        .captures_iter(html)
        .filter_map(|cap| cap.get(1).or_else(|| cap.get(2)))
        .map(|m| normalize_text(m.as_str()))
        .collect();

    let mut results = Vec::new();
    for (idx, cap) in title_re.captures_iter(html).enumerate() {
        if results.len() >= max_results {
            break;
        }
        let href = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let title_raw = cap.get(2).map(|m| m.as_str()).unwrap_or("");
        let title = normalize_text(title_raw);
        if title.is_empty() {
            continue;
        }
        let url = normalize_url(href);
        let snippet = snippets
            .get(idx)
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty());

        results.push(WebSearchEntry {
            title,
            url,
            snippet,
        });
    }

    results
}

fn is_duckduckgo_challenge(html: &str) -> bool {
    html.contains("anomaly-modal") || html.contains("Unfortunately, bots use DuckDuckGo too")
}

fn parse_bing_results(html: &str, max_results: usize) -> Vec<WebSearchEntry> {
    let mut results = Vec::new();
    for cap in get_bing_result_re().captures_iter(html) {
        if results.len() >= max_results {
            break;
        }
        let Some(block) = cap.get(1).map(|m| m.as_str()) else {
            continue;
        };
        let Some(title_cap) = get_bing_title_re().captures(block) else {
            continue;
        };
        let href = title_cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let title_raw = title_cap.get(2).map(|m| m.as_str()).unwrap_or("");
        let title = normalize_text(title_raw);
        if title.is_empty() {
            continue;
        }
        let snippet = get_bing_snippet_re()
            .captures(block)
            .and_then(|snippet_cap| snippet_cap.get(1))
            .map(|m| normalize_text(m.as_str()))
            .filter(|s| !s.is_empty());

        results.push(WebSearchEntry {
            title,
            url: normalize_bing_url(href),
            snippet,
        });
    }

    results
}

fn normalize_url(href: &str) -> String {
    if let Some(uddg) = extract_query_param(href, "uddg") {
        let decoded = percent_decode(&uddg);
        if !decoded.is_empty() {
            return decoded;
        }
    }
    if href.starts_with("//") {
        return format!("https:{href}");
    }
    if href.starts_with('/') {
        return format!("https://duckduckgo.com{href}");
    }
    href.to_string()
}

fn normalize_bing_url(href: &str) -> String {
    if let Some(encoded) = extract_query_param(href, "u") {
        let decoded = percent_decode(&encoded);
        let token = decoded.strip_prefix("a1").unwrap_or(&decoded);
        let mut padded = token.replace('-', "+").replace('_', "/");
        while !padded.len().is_multiple_of(4) {
            padded.push('=');
        }
        if let Ok(bytes) = general_purpose::STANDARD.decode(padded)
            && let Ok(url) = String::from_utf8(bytes)
            && (url.starts_with("http://") || url.starts_with("https://"))
        {
            return url;
        }
    }
    if href.starts_with("//") {
        return format!("https:{href}");
    }
    if href.starts_with('/') {
        return format!("https://www.bing.com{href}");
    }
    href.to_string()
}

fn normalize_text(text: &str) -> String {
    let stripped = strip_html_tags(text);
    let decoded = decode_html_entities(&stripped);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_html_tags(text: &str) -> String {
    get_tag_re().replace_all(text, "").to_string()
}

fn decode_html_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

fn url_encode(input: &str) -> String {
    crate::utils::url_encode(input)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = &input[i + 1..i + 3];
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
            }
            b'+' => out.push(b' '),
            _ => out.push(bytes[i]),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn extract_query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    for part in query.split('&') {
        let mut iter = part.splitn(2, '=');
        let name = iter.next().unwrap_or("");
        if name == key {
            return iter.next().map(str::to_string);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        SearchEndpoints, SearchProvider, WebSearchTool, extract_search_query,
        optional_search_max_results, provider_priority, run_bing_search_with_base_url,
        run_exa_search, run_provider_chain,
    };
    use crate::config::WebSearchBackend;
    use crate::tools::spec::ToolSpec;
    use serde_json::json;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn extract_search_query_accepts_legacy_query() {
        let query =
            extract_search_query(&json!({"query": " deepseek v4 "})).expect("query should parse");
        assert_eq!(query, "deepseek v4");
    }

    #[test]
    fn extract_search_query_accepts_q_alias() {
        let query =
            extract_search_query(&json!({"q": "deepseek v4 pro"})).expect("q alias should parse");
        assert_eq!(query, "deepseek v4 pro");
    }

    #[test]
    fn extract_search_query_accepts_array_form() {
        let input = json!({"search_query": [{"q": "deepseek api", "max_results": 3}]});
        let query = extract_search_query(&input).expect("array form should parse");
        assert_eq!(query, "deepseek api");
        assert_eq!(optional_search_max_results(&input), 3);
    }

    #[test]
    fn extract_search_query_rejects_missing_query() {
        let err = extract_search_query(&json!({"max_results": 2}))
            .expect_err("missing query should fail");
        assert!(format!("{err}").contains("missing required field 'query'"));
    }

    #[test]
    fn bing_backend_uses_bing_primary_priority() {
        assert_eq!(
            provider_priority(WebSearchBackend::Bing, false),
            vec![SearchProvider::Bing, SearchProvider::DuckDuckGo]
        );
    }

    #[test]
    fn exa_key_inserts_exa_before_configured_backend_chain() {
        assert_eq!(
            provider_priority(WebSearchBackend::Auto, true),
            vec![
                SearchProvider::Exa,
                SearchProvider::DuckDuckGo,
                SearchProvider::Bing
            ]
        );
    }

    #[test]
    fn tool_description_names_active_backend() {
        let tool = WebSearchTool::new(WebSearchBackend::Bing);
        assert!(tool.description().contains("Active backend: Bing first"));

        let tool = WebSearchTool::new(WebSearchBackend::Auto);
        assert!(tool.description().contains("Active backend: auto"));
    }

    #[tokio::test]
    async fn bing_primary_path_parses_bing_results() {
        let server = MockServer::start().await;
        let html = r#"
            <html><body>
              <ol>
                <li class="b_algo">
                  <h2><a href="https://www.bing.com/ck/a?u=a1aHR0cHM6Ly9leGFtcGxlLmNvbS9wYXRoP3E9MQ">Example &amp; Result</a></h2>
                  <div class="b_caption"><p>Snippet &amp; details</p></div>
                </li>
              </ol>
            </body></html>
        "#;
        Mock::given(method("GET"))
            .and(path("/search"))
            .and(query_param("q", "deepseek v4"))
            .respond_with(ResponseTemplate::new(200).set_body_string(html))
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let attempt = run_bing_search_with_base_url(&client, "deepseek v4", 5, &server.uri())
            .await
            .expect("bing primary search should parse mock response");

        assert_eq!(attempt.provider, SearchProvider::Bing);
        assert_eq!(attempt.results.len(), 1);
        assert_eq!(attempt.results[0].title, "Example & Result");
        assert_eq!(attempt.results[0].url, "https://example.com/path?q=1");
        assert_eq!(
            attempt.results[0].snippet.as_deref(),
            Some("Snippet & details")
        );
    }

    #[tokio::test]
    async fn exa_path_posts_api_request_and_parses_results() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/search"))
            .and(header("x-api-key", "test-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [{
                    "title": "Exa & Result",
                    "url": "https://example.com/exa",
                    "text": "Exa snippet & details"
                }]
            })))
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let attempt = run_exa_search(&client, None, "deepseek v4", 5, "test-key", &server.uri())
            .await
            .expect("exa search should parse mock response");

        assert_eq!(attempt.provider, SearchProvider::Exa);
        assert_eq!(attempt.results.len(), 1);
        assert_eq!(attempt.results[0].title, "Exa & Result");
        assert_eq!(attempt.results[0].url, "https://example.com/exa");
        assert_eq!(
            attempt.results[0].snippet.as_deref(),
            Some("Exa snippet & details")
        );
    }

    #[tokio::test]
    async fn exa_failure_falls_back_to_configured_chain() {
        let exa = MockServer::start().await;
        let duckduckgo = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/search"))
            .respond_with(ResponseTemplate::new(500).set_body_string("temporary failure"))
            .mount(&exa)
            .await;
        Mock::given(method("GET"))
            .and(path("/html/"))
            .and(query_param("q", "deepseek v4"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"
                <html><body>
                  <a class="result__a" href="https://example.com/ddg">DDG &amp; Result</a>
                  <a class="result__snippet">DDG snippet &amp; details</a>
                </body></html>
                "#,
            ))
            .mount(&duckduckgo)
            .await;

        let exa_base_url = exa.uri();
        let duckduckgo_base_url = duckduckgo.uri();
        let endpoints = SearchEndpoints {
            duckduckgo_base_url: &duckduckgo_base_url,
            bing_base_url: "https://unused.invalid",
            exa_base_url: &exa_base_url,
        };
        let client = reqwest::Client::new();
        let search = run_provider_chain(
            &client,
            None,
            "deepseek v4",
            5,
            &[SearchProvider::Exa, SearchProvider::DuckDuckGo],
            Some("test-key"),
            endpoints,
        )
        .await
        .expect("exa failure should fall back to DuckDuckGo");

        assert_eq!(search.source, SearchProvider::DuckDuckGo);
        assert_eq!(search.results.len(), 1);
        assert_eq!(search.results[0].title, "DDG & Result");
        assert!(
            search
                .warnings
                .iter()
                .any(|warning| warning.contains("Exa failed"))
        );
    }
}

//! Reranking provider boundary and OpenAI-compatible HTTP implementation.

use std::collections::HashSet;
use std::time::Duration;

use repository_state_store::RerankConfig;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Reranking provider failures.
#[derive(Debug, Error)]
pub enum RerankError {
    /// The transport failed or returned a non-success status.
    #[error("rerank request failed: {0}")]
    Request(String),
    /// The provider response was malformed.
    #[error("rerank response invalid: {0}")]
    Response(String),
}

/// One reranked document score.
#[derive(Debug, Clone, PartialEq)]
pub struct RerankScore {
    /// Index into the submitted document list.
    pub index: usize,
    /// Higher scores are more relevant.
    pub score: f32,
}

/// Scores documents against one query.
pub trait Reranker {
    /// Returns relevance scores for the submitted documents.
    fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<RerankScore>, RerankError>;
}

/// OpenAI-compatible HTTP reranking provider.
pub struct HttpReranker {
    client: Client,
    endpoint: String,
    model: String,
    max_document_bytes: usize,
    api_key: Option<String>,
}

impl HttpReranker {
    /// Creates a provider from config and an optional API key.
    pub fn new(config: &RerankConfig, api_key: Option<String>) -> Result<Self, RerankError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|error| RerankError::Request(error.to_string()))?;
        Ok(Self {
            client,
            endpoint: rerank_url(&config.endpoint),
            model: config.model.as_str().to_owned(),
            max_document_bytes: config.max_document_bytes,
            api_key: api_key.filter(|key| !key.trim().is_empty()),
        })
    }
}

impl Reranker for HttpReranker {
    #[tracing::instrument(skip_all, fields(documents = documents.len(), model = %self.model))]
    fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<RerankScore>, RerankError> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }
        let documents = documents
            .iter()
            .map(|document| truncate_utf8(document, self.max_document_bytes).to_owned())
            .collect::<Vec<_>>();
        let request = RerankRequest {
            model: &self.model,
            query,
            documents: &documents,
            top_n: documents.len(),
        };
        let mut last_error = String::new();
        for attempt in 0..3 {
            let mut builder = self.client.post(&self.endpoint).json(&request);
            if let Some(api_key) = &self.api_key {
                builder = builder.bearer_auth(api_key);
            }
            match builder.send() {
                Ok(response) => {
                    let status = response.status();
                    let body = response
                        .text()
                        .map_err(|error| RerankError::Request(error.to_string()))?;
                    if !status.is_success() {
                        last_error = format!("HTTP {status}: {}", body.trim());
                        if status.is_server_error()
                            || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                        {
                            std::thread::sleep(Duration::from_millis(200 * (attempt + 1) as u64));
                            continue;
                        }
                        return Err(RerankError::Request(last_error));
                    }
                    let response: RerankResponse = serde_json::from_str(&body)
                        .map_err(|error| RerankError::Response(error.to_string()))?;
                    return validate_scores(response.results, documents.len());
                }
                Err(error) => {
                    last_error = error.to_string();
                    std::thread::sleep(Duration::from_millis(200 * (attempt + 1) as u64));
                }
            }
        }
        Err(RerankError::Request(last_error))
    }
}

#[derive(Debug, Serialize)]
struct RerankRequest<'a> {
    model: &'a str,
    query: &'a str,
    documents: &'a [String],
    top_n: usize,
}

#[derive(Debug, Deserialize)]
struct RerankResponse {
    results: Vec<RerankItem>,
}

#[derive(Debug, Deserialize)]
struct RerankItem {
    index: usize,
    #[serde(alias = "score")]
    relevance_score: f32,
}

fn validate_scores(
    items: Vec<RerankItem>,
    document_count: usize,
) -> Result<Vec<RerankScore>, RerankError> {
    if items.is_empty() {
        return Err(RerankError::Response(
            "provider returned no relevance scores".to_owned(),
        ));
    }
    let mut seen = HashSet::new();
    let mut scores = Vec::with_capacity(items.len());
    for item in items {
        if item.index >= document_count {
            return Err(RerankError::Response(format!(
                "document index {} is outside the batch",
                item.index
            )));
        }
        if !seen.insert(item.index) {
            return Err(RerankError::Response(format!(
                "duplicate document index {}",
                item.index
            )));
        }
        scores.push(RerankScore {
            index: item.index,
            score: item.relevance_score,
        });
    }
    if scores.len() != document_count {
        return Err(RerankError::Response(format!(
            "expected {document_count} relevance scores, got {}",
            scores.len()
        )));
    }
    Ok(scores)
}

fn rerank_url(endpoint: &str) -> String {
    let endpoint = endpoint.trim_end_matches('/');
    if endpoint.ends_with("/rerank") || endpoint.ends_with("/reranks") {
        endpoint.to_owned()
    } else {
        format!("{endpoint}/rerank")
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].trim_end()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rerank_url_appends_path_once() {
        assert_eq!(
            rerank_url("https://api.example/v1"),
            "https://api.example/v1/rerank"
        );
        assert_eq!(
            rerank_url("https://api.example/v1/rerank"),
            "https://api.example/v1/rerank"
        );
        assert_eq!(
            rerank_url("https://api.example/v1/reranks"),
            "https://api.example/v1/reranks"
        );
    }

    #[test]
    fn rerank_request_includes_query_documents_and_top_n() {
        let documents = vec!["first".to_owned(), "second".to_owned()];
        let request = RerankRequest {
            model: "qwen3-rerank",
            query: "query",
            documents: &documents,
            top_n: 2,
        };
        let value = serde_json::to_value(request).unwrap();
        assert_eq!(value["model"], "qwen3-rerank");
        assert_eq!(value["query"], "query");
        assert_eq!(value["documents"][1], "second");
        assert_eq!(value["top_n"], 2);
    }

    #[test]
    fn rejects_out_of_range_and_duplicate_scores() {
        assert!(
            validate_scores(
                vec![RerankItem {
                    index: 2,
                    relevance_score: 0.5
                }],
                2
            )
            .is_err()
        );
        assert!(
            validate_scores(
                vec![
                    RerankItem {
                        index: 0,
                        relevance_score: 0.5
                    },
                    RerankItem {
                        index: 0,
                        relevance_score: 0.4
                    }
                ],
                2
            )
            .is_err()
        );
        assert!(validate_scores(Vec::new(), 0).is_err());
    }

    #[test]
    fn rejects_partial_score_sets() {
        let error = validate_scores(
            vec![RerankItem {
                index: 0,
                relevance_score: 0.5,
            }],
            2,
        )
        .unwrap_err();
        assert!(matches!(error, RerankError::Response(_)));
    }

    #[test]
    fn truncates_documents_without_breaking_utf8() {
        let text = "éééé";
        assert_eq!(truncate_utf8(text, 5), "éé");
        assert_eq!(truncate_utf8("short", 10), "short");
    }
}

//! Embedding provider boundary and OpenAI-compatible HTTP implementation.

use std::time::Duration;

use repository_state_store::EmbeddingConfig;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Embedding provider failures.
#[derive(Debug, Error)]
pub enum EmbedError {
    /// The transport failed or returned a non-success status.
    #[error("embedding request failed: {0}")]
    Request(String),
    /// The provider response was malformed.
    #[error("embedding response invalid: {0}")]
    Response(String),
    /// A returned vector does not match the configured dimension.
    #[error("embedding dimension mismatch: expected {expected}, got {actual}")]
    Dimension { expected: usize, actual: usize },
}

/// Converts text batches into embedding vectors.
///
/// Implementations may be shared across worker threads.
pub trait Embedder: Send + Sync {
    /// Embeds one batch of texts in input order.
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError>;
}

/// OpenAI-compatible HTTP embedding provider.
pub struct HttpEmbedder {
    client: Client,
    endpoint: String,
    model: String,
    dimension: usize,
    normalize: bool,
    api_key: Option<String>,
}

impl HttpEmbedder {
    /// Creates a provider from config and an optional API key.
    pub fn new(config: &EmbeddingConfig, api_key: Option<String>) -> Result<Self, EmbedError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|error| EmbedError::Request(error.to_string()))?;
        Ok(Self {
            client,
            endpoint: embeddings_url(&config.endpoint),
            model: config.model.as_str().to_owned(),
            dimension: config.dimension.get(),
            normalize: config.normalize,
            api_key: api_key.filter(|key| !key.trim().is_empty()),
        })
    }
}

impl Embedder for HttpEmbedder {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let request = EmbeddingRequest {
            model: &self.model,
            input: texts,
            dimensions: self.dimension,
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
                        .map_err(|error| EmbedError::Request(error.to_string()))?;
                    if !status.is_success() {
                        last_error = format!("HTTP {status}: {}", body.trim());
                        if status.is_server_error()
                            || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                        {
                            std::thread::sleep(Duration::from_millis(200 * (attempt + 1) as u64));
                            continue;
                        }
                        return Err(EmbedError::Request(last_error));
                    }
                    let response: EmbeddingResponse = serde_json::from_str(&body)
                        .map_err(|error| EmbedError::Response(error.to_string()))?;
                    if response.data.len() != texts.len() {
                        return Err(EmbedError::Response(format!(
                            "expected {} vectors, got {}",
                            texts.len(),
                            response.data.len()
                        )));
                    }
                    let mut vectors =
                        decode_embeddings(response.data, texts.len(), self.dimension)?;
                    if self.normalize {
                        for vector in &mut vectors {
                            normalize(vector);
                        }
                    }
                    return Ok(vectors);
                }
                Err(error) => {
                    last_error = error.to_string();
                    std::thread::sleep(Duration::from_millis(200 * (attempt + 1) as u64));
                }
            }
        }
        Err(EmbedError::Request(last_error))
    }
}

#[derive(Debug, Serialize)]
struct EmbeddingRequest<'a> {
    model: &'a str,
    input: &'a [String],
    /// Requests the configured Matryoshka output width from the provider.
    dimensions: usize,
}

#[derive(Debug, Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingItem>,
}

#[derive(Debug, Deserialize)]
struct EmbeddingItem {
    embedding: Vec<f32>,
    index: usize,
}

fn decode_embeddings(
    items: Vec<EmbeddingItem>,
    expected: usize,
    dimension: usize,
) -> Result<Vec<Vec<f32>>, EmbedError> {
    let mut vectors = vec![None; expected];
    for item in items {
        if item.index >= expected {
            return Err(EmbedError::Response(format!(
                "vector index {} is outside the batch",
                item.index
            )));
        }
        if vectors[item.index].is_some() {
            return Err(EmbedError::Response(format!(
                "duplicate vector index {}",
                item.index
            )));
        }
        if item.embedding.len() != dimension {
            return Err(EmbedError::Dimension {
                expected: dimension,
                actual: item.embedding.len(),
            });
        }
        vectors[item.index] = Some(item.embedding);
    }
    vectors
        .into_iter()
        .enumerate()
        .map(|(index, vector)| {
            vector.ok_or_else(|| EmbedError::Response(format!("missing vector for index {index}")))
        })
        .collect()
}

fn embeddings_url(endpoint: &str) -> String {
    let endpoint = endpoint.trim_end_matches('/');
    if endpoint.ends_with("/embeddings") {
        endpoint.to_owned()
    } else {
        format!("{endpoint}/embeddings")
    }
}

fn normalize(vector: &mut [f32]) {
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm > 0.0 {
        for value in vector {
            *value /= norm;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeddings_url_appends_path_once() {
        assert_eq!(
            embeddings_url("https://api.example/v1"),
            "https://api.example/v1/embeddings"
        );
        assert_eq!(
            embeddings_url("https://api.example/v1/embeddings"),
            "https://api.example/v1/embeddings"
        );
    }

    #[test]
    fn normalize_produces_unit_vectors() {
        let mut vector = vec![3.0, 4.0];
        normalize(&mut vector);
        assert!((vector[0] - 0.6).abs() < 1e-6);
        assert!((vector[1] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn embedding_request_sends_the_configured_dimensions() {
        let input = vec!["hello".to_owned()];
        let request = EmbeddingRequest {
            model: "qwen3-embedding",
            input: &input,
            dimensions: 512,
        };
        let value = serde_json::to_value(request).unwrap();
        assert_eq!(value["dimensions"], 512);
    }

    fn item(index: usize, value: f32) -> EmbeddingItem {
        EmbeddingItem {
            index,
            embedding: vec![value, value],
        }
    }

    #[test]
    fn decode_embeddings_orders_vectors_by_index() {
        let vectors = decode_embeddings(vec![item(1, 2.0), item(0, 1.0)], 2, 2).unwrap();
        assert_eq!(vectors, vec![vec![1.0, 1.0], vec![2.0, 2.0]]);
    }

    #[test]
    fn decode_embeddings_rejects_duplicate_indexes() {
        let error = decode_embeddings(vec![item(0, 1.0), item(0, 2.0)], 2, 2).unwrap_err();
        assert!(matches!(error, EmbedError::Response(_)));
    }

    #[test]
    fn decode_embeddings_rejects_missing_vectors() {
        let error = decode_embeddings(vec![item(0, 1.0)], 2, 2).unwrap_err();
        assert!(matches!(error, EmbedError::Response(_)));
    }

    #[test]
    fn embedding_response_requires_index() {
        assert!(
            serde_json::from_str::<EmbeddingResponse>(r#"{"data":[{"embedding":[1.0]}]}"#).is_err()
        );
    }
}

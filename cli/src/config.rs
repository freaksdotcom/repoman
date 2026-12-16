//! CLI configuration paths and per-user settings.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::PathBuf;

use repository_state_store::{
    EmbeddingConfig, EmbeddingModel, RerankConfig, RerankModel, VectorDimension,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Reasons the default state path cannot be resolved.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Neither `XDG_STATE_HOME` nor `HOME` is set.
    #[error("XDG_STATE_HOME and HOME are unset; pass --db PATH")]
    StateHomeUnavailable,
    /// Neither `XDG_CONFIG_HOME` nor `HOME` is set.
    #[error("XDG_CONFIG_HOME and HOME are unset; set REPOSITORY_STATE_CONFIG")]
    ConfigHomeUnavailable,
    /// The config file could not be read.
    #[error("read config {}: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// The config file is not valid TOML.
    #[error("parse config {}: {source}", path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    /// A configured value is invalid.
    #[error("{0}")]
    Invalid(String),
}

/// Per-user CLI settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Config {
    /// Search defaults.
    #[serde(default)]
    pub search: SearchSection,
    /// Embedding provider settings used by update, reindex, and search commands.
    #[serde(default)]
    pub embedding: Option<EmbeddingSection>,
    /// Reranking provider settings used by search commands.
    #[serde(default)]
    pub reranker: Option<RerankerSection>,
}

/// Search defaults from the config file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct SearchSection {
    /// Include terminal records in search results by default.
    #[serde(default)]
    pub include_terminal: bool,
}

/// Embedding provider settings from the config file.
///
/// The API key is intentionally excluded. It belongs in the provider
/// environment and is never written to config or the database.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct EmbeddingSection {
    /// OpenAI-compatible embedding endpoint.
    pub endpoint: String,
    /// Provider model identifier.
    pub model: String,
    /// Number of dimensions produced by the model.
    pub dimension: usize,
    /// Whether vectors are L2-normalized before storage.
    #[serde(default = "default_normalize")]
    pub normalize: bool,
    /// Maximum UTF-8 bytes in one chunk.
    #[serde(default = "default_chunk_max_bytes")]
    pub chunk_max_bytes: usize,
    /// Maximum texts sent in one embedding provider request.
    #[serde(default = "default_embedding_batch_size")]
    pub batch_size: usize,
    /// Maximum concurrent embedding requests during indexing.
    #[serde(default = "default_embedding_threads")]
    pub threads: usize,
}

/// Reranking provider settings from the config file.
///
/// The API key is intentionally excluded. It belongs in the provider
/// environment and is never written to config or the database.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct RerankerSection {
    /// OpenAI-compatible rerank endpoint.
    pub endpoint: String,
    /// Provider reranker model identifier.
    pub model: String,
    /// Number of vector candidates fetched before reranking.
    #[serde(default = "default_rerank_candidates")]
    pub candidates: usize,
    /// Maximum UTF-8 bytes of each document sent to the reranker.
    #[serde(default = "default_rerank_max_document_bytes")]
    pub max_document_bytes: usize,
}

/// Resolved config path and load status for diagnostics.
#[derive(Debug, Serialize)]
pub struct ConfigDiagnostics {
    /// Resolved config path.
    pub path: Option<PathBuf>,
    /// Why the default config path could not be resolved.
    pub path_error: Option<String>,
    /// Whether the config file exists.
    pub exists: bool,
    /// Parsed config, when valid.
    pub config: Option<Config>,
    /// Resolved embedding settings, when configured and valid.
    pub embedding: Option<EmbeddingConfig>,
    /// Resolved reranker settings, when configured and valid.
    pub reranker: Option<RerankConfig>,
    /// Whether search includes terminal records by default.
    pub include_terminal: bool,
    /// Load or validation error.
    pub error: Option<String>,
}

/// Returns the default SQLite database path.
///
/// `XDG_STATE_HOME` takes precedence. Otherwise the path is relative to
/// `$HOME/.local/state`.
pub fn default_state_database_path() -> Result<PathBuf, ConfigError> {
    state_database_path(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

/// Resolves the state database path from explicit environment values.
pub fn state_database_path(
    xdg_state_home: Option<OsString>,
    home: Option<OsString>,
) -> Result<PathBuf, ConfigError> {
    let base = match xdg_state_home.filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => match home.filter(|value| !value.is_empty()) {
            Some(path) => PathBuf::from(path).join(".local/state"),
            None => return Err(ConfigError::StateHomeUnavailable),
        },
    };
    Ok(base.join("repository-state/state.sqlite3"))
}

/// Returns the default per-user config path.
///
/// `REPOSITORY_STATE_CONFIG` takes precedence. Otherwise
/// `XDG_CONFIG_HOME` or `$HOME/.config` is used.
pub fn default_config_path() -> Result<PathBuf, ConfigError> {
    if let Some(path) =
        std::env::var_os("REPOSITORY_STATE_CONFIG").filter(|value| !value.is_empty())
    {
        return Ok(PathBuf::from(path));
    }
    config_path(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

/// Resolves the config path from explicit environment values.
pub fn config_path(
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
) -> Result<PathBuf, ConfigError> {
    let base = match xdg_config_home.filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => match home.filter(|value| !value.is_empty()) {
            Some(path) => PathBuf::from(path).join(".config"),
            None => return Err(ConfigError::ConfigHomeUnavailable),
        },
    };
    Ok(base.join("repository-state/config.toml"))
}

/// Loads a config file, treating a missing file as empty configuration.
pub fn load_config(path: &std::path::Path) -> Result<Config, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(content) => toml::from_str(&content).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        }),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Config::default()),
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Loads the default config path and its configuration.
pub fn load_default_config() -> Result<(PathBuf, Config), ConfigError> {
    let path = default_config_path()?;
    let config = load_config(&path)?;
    Ok((path, config))
}

impl Config {
    /// Converts the configured embedding section into the store-facing type.
    pub fn embedding_config(&self) -> Result<Option<EmbeddingConfig>, ConfigError> {
        let Some(section) = &self.embedding else {
            return Ok(None);
        };
        let endpoint = section.endpoint.trim();
        if endpoint.is_empty() {
            return Err(ConfigError::Invalid(
                "embedding.endpoint must be non-empty".to_owned(),
            ));
        }
        let model = section.model.trim();
        if model.is_empty() {
            return Err(ConfigError::Invalid(
                "embedding.model must be non-empty".to_owned(),
            ));
        }
        let dimension = VectorDimension::new(section.dimension).ok_or_else(|| {
            ConfigError::Invalid("embedding.dimension must be greater than zero".to_owned())
        })?;
        if section.chunk_max_bytes == 0 {
            return Err(ConfigError::Invalid(
                "embedding.chunk_max_bytes must be greater than zero".to_owned(),
            ));
        }
        if section.batch_size == 0 {
            return Err(ConfigError::Invalid(
                "embedding.batch_size must be greater than zero".to_owned(),
            ));
        }
        if !(1..=32).contains(&section.threads) {
            return Err(ConfigError::Invalid(
                "embedding.threads must be between 1 and 32".to_owned(),
            ));
        }
        Ok(Some(EmbeddingConfig {
            endpoint: endpoint.to_owned(),
            model: EmbeddingModel::new(model),
            dimension,
            normalize: section.normalize,
            chunk_max_bytes: section.chunk_max_bytes,
            batch_size: section.batch_size,
            threads: section.threads,
        }))
    }

    /// Converts the configured reranker section into the store-facing type.
    pub fn reranker_config(&self) -> Result<Option<RerankConfig>, ConfigError> {
        let Some(section) = &self.reranker else {
            return Ok(None);
        };
        let endpoint = section.endpoint.trim();
        if endpoint.is_empty() {
            return Err(ConfigError::Invalid(
                "reranker.endpoint must be non-empty".to_owned(),
            ));
        }
        let model = section.model.trim();
        if model.is_empty() {
            return Err(ConfigError::Invalid(
                "reranker.model must be non-empty".to_owned(),
            ));
        }
        if section.candidates == 0 || section.candidates > 4096 {
            return Err(ConfigError::Invalid(
                "reranker.candidates must be between 1 and 4096".to_owned(),
            ));
        }
        if section.max_document_bytes == 0 {
            return Err(ConfigError::Invalid(
                "reranker.max_document_bytes must be greater than zero".to_owned(),
            ));
        }
        Ok(Some(RerankConfig {
            endpoint: endpoint.to_owned(),
            model: RerankModel::new(model),
            candidates: section.candidates,
            max_document_bytes: section.max_document_bytes,
        }))
    }
}

/// Collects config path, load, and validation status for diagnostics.
pub fn diagnose() -> ConfigDiagnostics {
    let path = match default_config_path() {
        Ok(path) => path,
        Err(error) => {
            return ConfigDiagnostics {
                path: None,
                path_error: Some(error.to_string()),
                exists: false,
                config: None,
                embedding: None,
                reranker: None,
                include_terminal: false,
                error: None,
            };
        }
    };
    let mut diagnostics = ConfigDiagnostics {
        path: Some(path.clone()),
        path_error: None,
        exists: path.is_file(),
        config: None,
        embedding: None,
        reranker: None,
        include_terminal: false,
        error: None,
    };
    match load_config(&path) {
        Ok(config) => {
            let embedding = config.embedding_config();
            let reranker = config.reranker_config();
            diagnostics.include_terminal = config.search.include_terminal;
            diagnostics.config = Some(config);
            match embedding {
                Ok(embedding) => diagnostics.embedding = embedding,
                Err(error) => diagnostics.error = Some(error.to_string()),
            }
            match reranker {
                Ok(reranker) => diagnostics.reranker = reranker,
                Err(error) => diagnostics.error = Some(error.to_string()),
            }
        }
        Err(error) => diagnostics.error = Some(error.to_string()),
    }
    diagnostics
}

fn default_normalize() -> bool {
    true
}

fn default_chunk_max_bytes() -> usize {
    4 * 1024
}

fn default_embedding_batch_size() -> usize {
    32
}

fn default_embedding_threads() -> usize {
    4
}

fn default_rerank_candidates() -> usize {
    50
}

fn default_rerank_max_document_bytes() -> usize {
    2 * 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_xdg_state_home() {
        let path = state_database_path(Some("/tmp/state".into()), Some("/home/user".into()))
            .expect("path resolves");
        assert_eq!(
            path,
            PathBuf::from("/tmp/state/repository-state/state.sqlite3")
        );
    }

    #[test]
    fn falls_back_to_home() {
        let path = state_database_path(None, Some("/home/user".into())).expect("path resolves");
        assert_eq!(
            path,
            PathBuf::from("/home/user/.local/state/repository-state/state.sqlite3")
        );
    }

    #[test]
    fn ignores_empty_environment_values() {
        let path =
            state_database_path(Some("".into()), Some("/home/user".into())).expect("path resolves");
        assert_eq!(
            path,
            PathBuf::from("/home/user/.local/state/repository-state/state.sqlite3")
        );
    }

    #[test]
    fn reports_when_no_state_home_is_set() {
        assert!(matches!(
            state_database_path(Some("".into()), Some("".into())),
            Err(ConfigError::StateHomeUnavailable)
        ));
    }

    #[test]
    fn prefers_xdg_config_home() {
        let path = config_path(Some("/tmp/config".into()), Some("/home/user".into()))
            .expect("path resolves");
        assert_eq!(
            path,
            PathBuf::from("/tmp/config/repository-state/config.toml")
        );
    }

    #[test]
    fn falls_back_to_home_config() {
        let path = config_path(None, Some("/home/user".into())).expect("path resolves");
        assert_eq!(
            path,
            PathBuf::from("/home/user/.config/repository-state/config.toml")
        );
    }

    #[test]
    fn reports_when_no_config_home_is_set() {
        assert!(matches!(
            config_path(Some("".into()), Some("".into())),
            Err(ConfigError::ConfigHomeUnavailable)
        ));
    }

    fn temp_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "repository-state-config-{}-{}.toml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ))
    }

    #[test]
    fn loads_embedding_config_with_defaults() {
        let path = temp_path();
        std::fs::write(
            &path,
            r#"
[embedding]
endpoint = "https://embeddings.example/v1"
model = "embed-large"
dimension = 384
"#,
        )
        .unwrap();
        let config = load_config(&path).expect("config loads");
        let embedding = config
            .embedding_config()
            .expect("embedding config validates")
            .expect("embedding configured");
        assert_eq!(embedding.endpoint, "https://embeddings.example/v1");
        assert_eq!(embedding.model.as_str(), "embed-large");
        assert_eq!(embedding.dimension.get(), 384);
        assert!(embedding.normalize);
        assert_eq!(embedding.chunk_max_bytes, 4 * 1024);
        assert_eq!(embedding.batch_size, 32);
        assert_eq!(embedding.threads, 4);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn loads_configured_embedding_threads_and_batch_size() {
        let path = temp_path();
        std::fs::write(
            &path,
            r#"
[embedding]
endpoint = "https://embeddings.example/v1"
model = "embed-large"
dimension = 384
threads = 8
batch_size = 16
"#,
        )
        .unwrap();
        let config = load_config(&path).expect("config loads");
        let embedding = config
            .embedding_config()
            .expect("embedding config validates")
            .expect("embedding configured");
        assert_eq!(embedding.threads, 8);
        assert_eq!(embedding.batch_size, 16);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_invalid_embedding_threads() {
        let path = temp_path();
        std::fs::write(
            &path,
            r#"
[embedding]
endpoint = "https://embeddings.example/v1"
model = "embed-large"
dimension = 384
threads = 0
"#,
        )
        .unwrap();
        let config = load_config(&path).expect("config loads");
        assert!(config.embedding_config().is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_invalid_embedding_batch_size() {
        let path = temp_path();
        std::fs::write(
            &path,
            r#"
[embedding]
endpoint = "https://embeddings.example/v1"
model = "embed-large"
dimension = 384
batch_size = 0
"#,
        )
        .unwrap();
        let config = load_config(&path).expect("config loads");
        assert!(config.embedding_config().is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_config_is_empty() {
        let config = load_config(&temp_path()).expect("missing config is empty");
        assert_eq!(config, Config::default());
    }

    #[test]
    fn rejects_invalid_embedding_dimension() {
        let path = temp_path();
        std::fs::write(
            &path,
            r#"
[embedding]
endpoint = "https://embeddings.example/v1"
model = "embed-large"
dimension = 0
"#,
        )
        .unwrap();
        let config = load_config(&path).expect("config loads");
        assert!(config.embedding_config().is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn loads_reranker_config_with_defaults() {
        let path = temp_path();
        std::fs::write(
            &path,
            r#"
[reranker]
endpoint = "https://reranker.example/v1"
model = "qwen3-rerank"
"#,
        )
        .unwrap();
        let config = load_config(&path).expect("config loads");
        let reranker = config
            .reranker_config()
            .expect("reranker config validates")
            .expect("reranker configured");
        assert_eq!(reranker.endpoint, "https://reranker.example/v1");
        assert_eq!(reranker.model.as_str(), "qwen3-rerank");
        assert_eq!(reranker.candidates, 50);
        assert_eq!(reranker.max_document_bytes, 2 * 1024);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn loads_include_terminal_default() {
        let path = temp_path();
        std::fs::write(&path, "[search]\ninclude_terminal = true\n").unwrap();
        let config = load_config(&path).expect("config loads");
        assert!(config.search.include_terminal);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_invalid_reranker_candidates() {
        let path = temp_path();
        std::fs::write(
            &path,
            r#"
[reranker]
endpoint = "https://reranker.example/v1"
model = "qwen3-rerank"
candidates = 0
"#,
        )
        .unwrap();
        let config = load_config(&path).expect("config loads");
        assert!(config.reranker_config().is_err());
        std::fs::remove_file(path).unwrap();
    }
}

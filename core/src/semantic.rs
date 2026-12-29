//! Optional local embeddings. Capture and lexical search stay usable without models.

pub mod assets;
pub mod encoder;
pub mod vectors;
pub mod worker;

pub use assets::{
    download_opt_in, download_with, opt_in, pause, remove, retry_with, status, ArtifactSource,
    AssetStatus, MapSource,
};
pub use encoder::{
    chunk_passage, chunk_query, cosine, count_prefixed_tokens, encode_passages, encode_queries,
    validate_embedding, Encoder, FakeEncoder, TextChunk, DIMENSIONS, MAX_TOKENS, PASSAGE_PREFIX,
    QUERY_PREFIX,
};

pub use vectors::sidecar_path;
pub use worker::{
    begin_migration, content_revision, default_generation, desired_objects, drain_jobs,
    drain_jobs_in, nearest_checked, publish_job, published_revision, switch_if_ready,
};

pub use assets::{assets_ready_in, cache_dir as asset_cache_dir, defer, disable};

#[cfg(feature = "semantic")]
pub use encoder::{asset_dir, OnnxEncoder};

#[cfg(feature = "semantic")]
pub use vectors::{passage_id, GenerationSpec, Passage, VectorReader};

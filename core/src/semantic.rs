//! Optional local embeddings. Capture and lexical search stay usable without models.

pub mod encoder;

pub use encoder::{
    chunk_passage, chunk_query, cosine, count_prefixed_tokens, encode_passages, encode_queries,
    validate_embedding, Encoder, FakeEncoder, TextChunk, DIMENSIONS, MAX_TOKENS, PASSAGE_PREFIX,
    QUERY_PREFIX,
};

#[cfg(feature = "semantic")]
pub use encoder::{asset_dir, OnnxEncoder};

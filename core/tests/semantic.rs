use pith_core::semantic::{
    chunk_passage, chunk_query, cosine, count_prefixed_tokens, encode_passages, encode_queries,
    validate_embedding, Encoder, FakeEncoder, DIMENSIONS, MAX_TOKENS, PASSAGE_PREFIX, QUERY_PREFIX,
};

fn assert_unit(vec: &[f32]) {
    validate_embedding(vec).unwrap();
    let norm = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-5, "norm {norm}");
}

#[test]
fn fake_encoder_runs_offline_for_english_vietnamese_and_mixed() {
    let encoder = FakeEncoder;
    let texts = [
        "Where is the Topup voucher UI?".to_string(),
        "Giao diện voucher Topup ở đâu?".to_string(),
        "Topup voucher UI lỗi hiển thị trên iPhone.".to_string(),
    ];
    let queries = encode_queries(&encoder, &texts).unwrap();
    let passages = encode_passages(&encoder, &texts).unwrap();
    assert_eq!(queries.len(), 3);
    assert_eq!(passages.len(), 3);
    for (q, p) in queries.iter().zip(&passages) {
        assert_unit(q);
        assert_unit(p);
        assert_ne!(q, p);
    }
}

#[test]
fn prefixes_are_applied_before_encode() {
    assert_eq!(QUERY_PREFIX, "query: ");
    assert_eq!(PASSAGE_PREFIX, "passage: ");
    let encoder = FakeEncoder;
    let raw = vec!["padded example".to_string()];
    let query = encode_queries(&encoder, &raw).unwrap();
    let passage = encode_passages(&encoder, &raw).unwrap();
    let direct_query = encoder
        .encode(&[format!("{QUERY_PREFIX}{}", raw[0])])
        .unwrap();
    let direct_passage = encoder
        .encode(&[format!("{PASSAGE_PREFIX}{}", raw[0])])
        .unwrap();
    assert_eq!(query, direct_query);
    assert_eq!(passage, direct_passage);
}

#[test]
fn padded_and_truncated_examples_keep_byte_spans_on_the_original_note() {
    let short = "Hi.";
    let short_chunks = chunk_query(short);
    assert_eq!(short_chunks.len(), 1);
    assert_eq!(short_chunks[0].start, 0);
    assert_eq!(short_chunks[0].end, short.len());
    assert_eq!(short_chunks[0].text, short);
    assert_eq!(&short[short_chunks[0].start..short_chunks[0].end], short);

    let long = "Payment retry is blocked because the card processor timed out. ".repeat(80);
    let chunks = chunk_passage(&long);
    assert!(!chunks.is_empty());
    assert!(
        chunks.len() > 1 || count_prefixed_tokens(&format!("{PASSAGE_PREFIX}{long}")) > MAX_TOKENS
    );
    let mut covered = 0;
    for chunk in &chunks {
        assert!(chunk.start < chunk.end);
        assert!(chunk.end <= long.len());
        assert_eq!(&long[chunk.start..chunk.end], chunk.text);
        let prefixed = format!("{PASSAGE_PREFIX}{}", chunk.text);
        assert!(
            count_prefixed_tokens(&prefixed) <= MAX_TOKENS,
            "chunk exceeded {MAX_TOKENS} tokens"
        );
        covered += chunk.end - chunk.start;
    }
    assert_eq!(chunks[0].start, 0);
    assert_eq!(chunks.last().unwrap().end, long.len());
    assert!(covered >= long.len() - chunks.len());
}

#[test]
fn vietnamese_sentence_spans_stay_on_original_bytes() {
    let note = "Thanh toán bị chặn. Cổng thẻ hết thời gian chờ.";
    let chunks = chunk_passage(note);
    assert!(!chunks.is_empty());
    for chunk in chunks {
        assert_eq!(&note[chunk.start..chunk.end], chunk.text);
        assert!(note.is_char_boundary(chunk.start));
        assert!(note.is_char_boundary(chunk.end));
    }
}

#[test]
fn oversized_sentence_uses_tokenizer_fallback_within_512() {
    let note = "alpha ".repeat(800);
    let chunks = chunk_query(&note);
    assert!(chunks.len() > 1);
    for chunk in &chunks {
        assert_eq!(&note[chunk.start..chunk.end], chunk.text);
        let prefixed = format!("{QUERY_PREFIX}{}", chunk.text);
        assert!(count_prefixed_tokens(&prefixed) <= MAX_TOKENS);
    }
    assert_eq!(chunks.first().unwrap().start, 0);
    assert_eq!(chunks.last().unwrap().end, note.len());
}

fn assert_multibyte_chunks(note: &str, prefix: &str, chunks: &[pith_core::semantic::TextChunk]) {
    assert!(
        !chunks.is_empty(),
        "oversized multibyte note produced no chunks"
    );
    let mut cursor = 0;
    for chunk in chunks {
        assert_eq!(
            chunk.start, cursor,
            "chunks must cover the note without gaps"
        );
        assert!(chunk.start < chunk.end);
        assert!(note.is_char_boundary(chunk.start));
        assert!(note.is_char_boundary(chunk.end));
        assert_eq!(&note[chunk.start..chunk.end], chunk.text);
        let prefixed = format!("{prefix}{}", chunk.text);
        assert!(
            count_prefixed_tokens(&prefixed) <= MAX_TOKENS,
            "chunk exceeded {MAX_TOKENS} tokens"
        );
        cursor = chunk.end;
    }
    assert_eq!(cursor, note.len());
    assert_eq!(chunks.first().unwrap().start, 0);
    assert_eq!(chunks.last().unwrap().end, note.len());
}

#[test]
fn oversized_cjk_and_vietnamese_split_on_char_boundaries() {
    let cjk = "字".repeat(600);
    let cjk_chunks = chunk_query(&cjk);
    assert_multibyte_chunks(&cjk, QUERY_PREFIX, &cjk_chunks);

    let vietnamese = "Thanh toán bị chặn vì cổng thẻ hết thời gian chờ ".repeat(80);
    let vi_chunks = chunk_passage(&vietnamese);
    assert_multibyte_chunks(&vietnamese, PASSAGE_PREFIX, &vi_chunks);
}

#[test]
fn prefix_and_special_tokens_count_toward_512() {
    let short = format!("{QUERY_PREFIX}Hi.");
    let n = count_prefixed_tokens(&short);
    assert!(n >= 3, "prefix and special tokens must be counted, got {n}");
    assert!(n <= MAX_TOKENS);
}

#[test]
fn invalid_dimensions_and_nonfinite_values_are_rejected() {
    assert!(validate_embedding(&[0.1; 8]).is_err());
    let mut nan = vec![0.0; DIMENSIONS];
    nan[0] = f32::NAN;
    assert!(validate_embedding(&nan).is_err());
    let mut inf = vec![0.0; DIMENSIONS];
    inf[3] = f32::INFINITY;
    assert!(validate_embedding(&inf).is_err());
    let ok = FakeEncoder
        .encode(&["query: finite".to_string()])
        .unwrap()
        .pop()
        .unwrap();
    validate_embedding(&ok).unwrap();
}

#[test]
fn fake_encoder_is_deterministic() {
    let encoder = FakeEncoder;
    let texts = vec!["same text".to_string()];
    let a = encoder.encode(&texts).unwrap();
    let b = encoder.encode(&texts).unwrap();
    assert_eq!(a, b);
    assert!(cosine(&a[0], &b[0]).unwrap() >= 0.999);
}

#[cfg(feature = "semantic")]
mod real {
    use super::*;
    use pith_core::semantic::{asset_dir, OnnxEncoder};
    use std::path::Path;

    fn assets_ready() -> bool {
        OnnxEncoder::open().is_ok()
    }

    #[test]
    fn missing_or_mismatched_assets_are_blocked() {
        let missing = Path::new("/tmp/pith-e5-missing-assets-do-not-create");
        assert!(OnnxEncoder::open_from(missing).is_err());

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tokenizer.json"), b"not-a-tokenizer").unwrap();
        std::fs::create_dir(dir.path().join("onnx")).unwrap();
        std::fs::write(
            dir.path().join("onnx").join("model_quantized.onnx"),
            b"fake",
        )
        .unwrap();
        match OnnxEncoder::open_from(dir.path()) {
            Ok(_) => panic!("mismatched assets must not encode"),
            Err(err) => {
                let msg = err.to_string();
                assert!(
                    msg.contains("hash mismatch") || msg.contains("missing"),
                    "{msg}"
                );
            }
        }
    }

    #[test]
    fn real_int8_matches_same_artifact_and_compares_fp32_separately() {
        if !assets_ready() {
            eprintln!(
                "skip real encoder: verified assets are not in {}",
                asset_dir().display()
            );
            return;
        }
        let int8 = OnnxEncoder::open().unwrap();
        let texts = [
            "query: Where is the Topup voucher UI?",
            "passage: The Topup voucher screen is under Settings.",
            "query: Giao diện voucher Topup ở đâu?",
            "passage: Màn hình voucher Topup nằm trong Cài đặt.",
            "passage: Topup voucher UI lỗi hiển thị trên iPhone.",
            "query: Hi.",
            "passage: Payment retry is blocked because the card processor timed out.",
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
        let first = int8.encode(&texts).unwrap();
        let second = int8.encode(&texts).unwrap();
        for (a, b) in first.iter().zip(&second) {
            assert_unit(a);
            assert!(cosine(a, b).unwrap() >= 0.999);
        }

        match OnnxEncoder::open_fp32() {
            Ok(fp32) => {
                let fp = fp32.encode(&texts).unwrap();
                for (q, p) in first.iter().zip(&fp) {
                    let sim = cosine(q, p).unwrap();
                    eprintln!("int8 vs fp32 cosine {sim:.6}");
                    assert!(sim.is_finite());
                }
            }
            Err(err) => eprintln!("skip fp32 comparison: {err}"),
        }
    }
}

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

fn disposable_kb() -> (tempfile::TempDir, pith_core::kb::Kb) {
    let dir = tempfile::tempdir().unwrap();
    let kb = pith_core::kb::Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    (dir, kb)
}

fn rebuild_lexical(kb: &pith_core::kb::Kb) {
    let notes = pith_core::inbox::read_all(kb).unwrap();
    let knowledge = pith_core::store::load(kb).unwrap();
    let registry = pith_core::entities::Registry::from_knowledge(&knowledge);
    let state = pith_core::state::compute(&knowledge, &notes, &registry);
    pith_core::index::rebuild(kb, &knowledge, &notes, &state).unwrap();
}

fn lexical_hits(kb: &pith_core::kb::Kb, query: &str) -> Vec<pith_core::index::Hit> {
    pith_core::index::Index::open(kb)
        .unwrap()
        .search(query, 5)
        .unwrap()
}

#[test]
fn lexical_search_survives_missing_semantic_sidecar() {
    let (_dir, kb) = disposable_kb();
    let at = chrono::DateTime::parse_from_rfc3339("2026-12-12T10:00:00+07:00").unwrap();
    pith_core::inbox::append(&kb, "Payment retry is blocked", at).unwrap();
    rebuild_lexical(&kb);
    assert!(!pith_core::semantic::sidecar_path(&kb).exists());
    let hits = lexical_hits(&kb, "Payment");
    assert!(
        hits.iter()
            .any(|hit| hit.snippet.contains("Payment") || hit.kind == "note"),
        "{hits:?}"
    );
}

#[test]
fn lexical_search_survives_corrupt_semantic_sidecar() {
    let (_dir, kb) = disposable_kb();
    let at = chrono::DateTime::parse_from_rfc3339("2026-12-12T10:00:00+07:00").unwrap();
    pith_core::inbox::append(&kb, "Payment retry is blocked", at).unwrap();
    rebuild_lexical(&kb);
    let before = lexical_hits(&kb, "Payment");
    assert!(!before.is_empty(), "lexical search should find the note");
    std::fs::create_dir_all(kb.pith_dir()).unwrap();
    std::fs::write(
        pith_core::semantic::sidecar_path(&kb),
        b"not a sqlite database",
    )
    .unwrap();
    let after = lexical_hits(&kb, "Payment");
    assert_eq!(before, after);
}

#[cfg(feature = "semantic")]
mod vectors {
    use super::*;
    use pith_core::semantic::{
        passage_id, sidecar_path, Encoder, FakeEncoder, GenerationSpec, Passage, VectorReader,
        DIMENSIONS,
    };
    use std::time::Instant;

    fn spec(id: &str) -> GenerationSpec {
        GenerationSpec {
            id: id.into(),
            model: "multilingual-e5-small".into(),
            tokenizer: "e5-small".into(),
            prep: "e5-prefix-v1".into(),
        }
    }

    fn unit(axis: usize, mix: f32) -> Vec<f32> {
        let mut values = vec![0f32; DIMENSIONS];
        values[axis] = 1.0;
        if mix != 0.0 {
            values[(axis + 1) % DIMENSIONS] = mix;
        }
        let norm = values.iter().map(|x| x * x).sum::<f32>().sqrt();
        for value in &mut values {
            *value /= norm;
        }
        values
    }

    fn passage(id: &str, project: &str, embedding: Vec<f32>) -> Passage {
        Passage {
            object_id: id.into(),
            revision: "r1".into(),
            part: 0,
            project: Some(project.into()),
            start_byte: 0,
            end_byte: 12,
            embedding,
        }
    }

    fn ids(hits: &[(String, f32)]) -> Vec<&str> {
        hits.iter().map(|hit| hit.0.as_str()).collect()
    }

    #[test]
    fn sidecar_lives_outside_index_replacement() {
        let (_dir, kb) = disposable_kb();
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-12T10:00:00+07:00").unwrap();
        pith_core::inbox::append(&kb, "Payment retry is blocked", at).unwrap();
        rebuild_lexical(&kb);
        let mut reader = VectorReader::create(&kb).unwrap();
        assert_eq!(reader.path(), sidecar_path(&kb));
        assert!(sidecar_path(&kb).ends_with(".pith/semantic.sqlite"));
        reader.put_generation(&spec("g1"), true).unwrap();
        reader
            .put_passage("g1", &passage("note-a", "gift", unit(0, 0.0)))
            .unwrap();
        let before = std::fs::read(sidecar_path(&kb)).unwrap();
        rebuild_lexical(&kb);
        assert_eq!(std::fs::read(sidecar_path(&kb)).unwrap(), before);
        let reader = VectorReader::open(&kb).unwrap();
        let hits = reader.nearest("g1", &unit(0, 0.0), None, 1).unwrap();
        assert_eq!(ids(&hits), vec![passage_id("note-a", 0)]);
        assert!(!lexical_hits(&kb, "Payment").is_empty());
    }

    #[test]
    fn sqlite_vec_matches_exact_scoped_cosine() {
        let dir = tempfile::tempdir().unwrap();
        let mut reader = VectorReader::create_at(&dir.path().join("semantic.sqlite")).unwrap();
        reader.put_generation(&spec("g1"), true).unwrap();
        let encoder = FakeEncoder;
        let texts = [
            "Gift voucher screen",
            "Topup payment retry",
            "Gift checkout latency",
            "Unrelated calendar note",
        ];
        for (i, text) in texts.iter().enumerate() {
            let embedding = encoder
                .encode(&[format!("passage: {text}")])
                .unwrap()
                .pop()
                .unwrap();
            let project = if i % 2 == 0 { "gift" } else { "topup" };
            reader
                .put_passage("g1", &passage(&format!("p{i}"), project, embedding))
                .unwrap();
        }
        let query = encoder
            .encode(&["query: Gift voucher screen".into()])
            .unwrap()
            .pop()
            .unwrap();
        let knn = reader.nearest("g1", &query, None, 3).unwrap();
        let oracle = reader.exact_nearest("g1", &query, None, 3).unwrap();
        assert_eq!(ids(&knn), ids(&oracle));
        for (got, want) in knn.iter().zip(&oracle) {
            assert!((got.1 - want.1).abs() < 1e-5, "{got:?} vs {want:?}");
            assert!(got.1.is_finite());
        }
        assert!(knn.windows(2).all(
            |pair| pair[0].1 > pair[1].1 || (pair[0].1 == pair[1].1 && pair[0].0 <= pair[1].0)
        ));
    }

    #[test]
    fn scoped_filter_keeps_the_only_in_scope_neighbor() {
        let dir = tempfile::tempdir().unwrap();
        let mut reader = VectorReader::create_at(&dir.path().join("semantic.sqlite")).unwrap();
        reader.put_generation(&spec("g1"), true).unwrap();
        for i in 0..6 {
            reader
                .put_passage(
                    "g1",
                    &passage(
                        &format!("gift-{i}"),
                        "gift",
                        unit(0, 0.01 * (i as f32 + 1.0)),
                    ),
                )
                .unwrap();
        }
        reader
            .put_passage("g1", &passage("topup-only", "topup", unit(1, 0.0)))
            .unwrap();
        let query = unit(0, 0.0);
        let global = reader.nearest("g1", &query, None, 3).unwrap();
        assert!(
            global.iter().all(|hit| hit.0.starts_with("gift-")),
            "global top-k should be gift distractors, got {global:?}"
        );
        let filtered_after_global: Vec<_> = global
            .iter()
            .filter(|hit| hit.0.starts_with("topup-"))
            .cloned()
            .collect();
        assert!(
            filtered_after_global.is_empty(),
            "global top-k then filter must drop the only topup neighbour"
        );
        let scoped = reader.nearest("g1", &query, Some("topup"), 3).unwrap();
        let oracle = reader
            .exact_nearest("g1", &query, Some("topup"), 3)
            .unwrap();
        assert_eq!(ids(&scoped), vec![passage_id("topup-only", 0)]);
        assert_eq!(ids(&scoped), ids(&oracle));
        assert!((scoped[0].1 - oracle[0].1).abs() < 1e-5);
    }

    #[test]
    fn generations_do_not_share_distance_comparisons() {
        let dir = tempfile::tempdir().unwrap();
        let mut reader = VectorReader::create_at(&dir.path().join("semantic.sqlite")).unwrap();
        reader.put_generation(&spec("old"), false).unwrap();
        reader.put_generation(&spec("new"), true).unwrap();
        reader
            .put_passage("old", &passage("old-hit", "gift", unit(1, 0.0)))
            .unwrap();
        reader
            .put_passage("new", &passage("new-hit", "gift", unit(0, 0.0)))
            .unwrap();
        let query = unit(0, 0.0);
        let old = reader.nearest("old", &query, None, 3).unwrap();
        let new = reader.nearest("new", &query, None, 3).unwrap();
        assert_eq!(ids(&old), vec![passage_id("old-hit", 0)]);
        assert_eq!(ids(&new), vec![passage_id("new-hit", 0)]);
        assert!(new[0].1 > old[0].1);
    }

    #[test]
    fn nearest_breaks_score_ties_by_passage_id() {
        let dir = tempfile::tempdir().unwrap();
        let mut reader = VectorReader::create_at(&dir.path().join("semantic.sqlite")).unwrap();
        reader.put_generation(&spec("g1"), true).unwrap();
        let same = unit(0, 0.0);
        reader
            .put_passage("g1", &passage("zeta", "gift", same.clone()))
            .unwrap();
        reader
            .put_passage("g1", &passage("alpha", "gift", same.clone()))
            .unwrap();
        let hits = reader.nearest("g1", &same, None, 2).unwrap();
        assert_eq!(
            ids(&hits),
            vec![passage_id("alpha", 0), passage_id("zeta", 0)]
        );
        assert!((hits[0].1 - hits[1].1).abs() < 1e-6);
    }

    #[test]
    fn stable_row_ids_and_transactional_delete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("semantic.sqlite");
        let mut reader = VectorReader::create_at(&path).unwrap();
        reader.put_generation(&spec("g1"), true).unwrap();
        let first = reader
            .put_passage("g1", &passage("note-a", "gift", unit(0, 0.0)))
            .unwrap();
        let again = reader
            .put_passage("g1", &passage("note-a", "gift", unit(0, 0.2)))
            .unwrap();
        assert_eq!(first, again);
        reader.delete_passage("g1", "note-a", "r1", 0).unwrap();
        let hits = reader.nearest("g1", &unit(0, 0.0), None, 3).unwrap();
        assert!(hits.is_empty(), "{hits:?}");
        let conn = rusqlite::Connection::open(&path).unwrap();
        let passages: i64 = conn
            .query_row("SELECT COUNT(*) FROM passages", [], |r| r.get(0))
            .unwrap();
        let vectors: i64 = conn
            .query_row("SELECT COUNT(*) FROM vectors", [], |r| r.get(0))
            .unwrap();
        assert_eq!((passages, vectors), (0, 0));
    }

    #[test]
    fn read_revalidates_generation_dimensions_and_scope() {
        let dir = tempfile::tempdir().unwrap();
        let mut reader = VectorReader::create_at(&dir.path().join("semantic.sqlite")).unwrap();
        reader.put_generation(&spec("g1"), true).unwrap();
        reader
            .put_passage("g1", &passage("gift-a", "gift", unit(0, 0.0)))
            .unwrap();
        reader
            .put_passage("g1", &passage("topup-a", "topup", unit(1, 0.0)))
            .unwrap();
        assert!(reader.nearest("missing", &unit(0, 0.0), None, 1).is_err());
        assert!(reader.nearest("g1", &[1.0, 0.0], None, 1).is_err());
        let scoped = reader
            .nearest("g1", &unit(0, 0.0), Some("gift"), 5)
            .unwrap();
        assert_eq!(ids(&scoped), vec![passage_id("gift-a", 0)]);
    }

    #[test]
    fn corrupt_sidecar_does_not_block_lexical_search() {
        let (_dir, kb) = disposable_kb();
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-12T10:00:00+07:00").unwrap();
        pith_core::inbox::append(&kb, "Payment retry is blocked", at).unwrap();
        rebuild_lexical(&kb);
        VectorReader::create(&kb).unwrap();
        std::fs::write(sidecar_path(&kb), b"corrupt sidecar").unwrap();
        assert!(VectorReader::open(&kb).is_err());
        assert!(!lexical_hits(&kb, "Payment").is_empty());
    }

    #[test]
    fn broken_assets_leave_lexical_search_available() {
        let (_dir, kb) = disposable_kb();
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-12T10:00:00+07:00").unwrap();
        pith_core::inbox::append(&kb, "Payment retry is blocked", at).unwrap();
        rebuild_lexical(&kb);
        let missing = std::path::Path::new("/tmp/pith-e5-missing-assets-do-not-create");
        assert!(pith_core::semantic::OnnxEncoder::open_from(missing).is_err());
        assert!(!lexical_hits(&kb, "Payment").is_empty());
    }

    #[test]
    fn small_sidecar_benchmark_against_exact_oracle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("semantic.sqlite");
        let mut reader = VectorReader::create_at(&path).unwrap();
        reader.put_generation(&spec("g1"), true).unwrap();
        const N: usize = 64;
        for i in 0..N {
            let project = if i % 5 == 0 { "topup" } else { "gift" };
            reader
                .put_passage(
                    "g1",
                    &passage(&format!("p{i:02}"), project, unit(i % 8, (i as f32) * 0.01)),
                )
                .unwrap();
        }
        let query = unit(0, 0.0);
        let start = Instant::now();
        let oracle = reader.exact_nearest("g1", &query, None, 5).unwrap();
        let exact_us = start.elapsed().as_micros();
        let start = Instant::now();
        let knn = reader.nearest("g1", &query, None, 5).unwrap();
        let knn_us = start.elapsed().as_micros();
        let start = Instant::now();
        let scoped = reader.nearest("g1", &query, Some("topup"), 5).unwrap();
        let scoped_us = start.elapsed().as_micros();
        let scoped_oracle = reader
            .exact_nearest("g1", &query, Some("topup"), 5)
            .unwrap();
        assert_eq!(ids(&knn), ids(&oracle));
        assert_eq!(ids(&scoped), ids(&scoped_oracle));
        let bytes = std::fs::metadata(&path).unwrap().len();
        eprintln!(
            "semantic sidecar passages={N} bytes={bytes} exact_us={exact_us} knn_us={knn_us} scoped_us={scoped_us} global_ids={:?} scoped_ids={:?}",
            ids(&knn),
            ids(&scoped)
        );
        assert!(bytes > 0);
    }
}

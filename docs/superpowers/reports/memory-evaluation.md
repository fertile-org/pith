# Bilingual memory evaluation

The synthetic dataset was reviewed by a second reader and frozen at Git revision `07b1623c4598798853b7f285054704e6d505bc07` before scoring. The fixture digest is `sha256:d01528860a3badcf34c7e35f38a12018f2a4ac3f402f0d6868575f3820f89e90`. The generator and reviewed label rules are in [fixtures/memory/v1](../../../fixtures/memory/v1). Regenerating the JSONL files with `python3 fixtures/memory/v1/generate.py` should reproduce the frozen bytes.

The development split contains 40 Ask requests and 41 filing requests, including Harbor. The held-out split contains 200 requests per intent and 50 per language per intent. There are 160 uniquely resolvable held-out requests per intent, 20 concurrent-owner requests with two relevant targets, and 20 no-match requests. Projects and paraphrase families are disjoint across splits. Labels come from the generated episode history and scenario rules before retrieval. The second review checked the rules and a sample of generated rows, including the superseded status on the same scoped identity. The episodes share templates and domains within each split. The rule-generated labels and sampled review leave the requested minimum of 200 independently labeled held-out requests per intent unmet. These counts establish regression coverage on synthetic cases, with limited evidence about generalization to independently authored requests or owner data.

## Phase 1 baseline

The measured product code is from `566a30448ad777c3abeb92d393249447156ab7d2`. Each request used the same captured text, local date, and stored episode for the modes. The Ask control uses the question verbatim as one Search term and runs `Memory::retrieve`. It measures the literal lexical path and excludes model query planning and answer generation. Phase 1 lexical search joins tokens conjunctively, so request wording that never appears in evidence yielded empty bundles even for literal-title cases. This baseline cannot estimate Ask recall with a model-generated plan.

Both flows score item identity and source availability separately. Filing uses the production `Memory::filing` context. Item identities come from the entity candidates, open items, and recent facts in context order. Ask projects facts and notes in the result bundle to their associated item IDs and retains the original IDs for source scoring. Recall uses the first five distinct item IDs divided by all distinct gold item IDs across requests. Empty-gold false positives count requests returning any item candidate. Forbidden-target counts record identity exposure among the first five and exclude IDs shared with a relevant item. Forbidden-source counts cover all supplied note and fact IDs. A superseded fact can supply a correct identity and forbidden source simultaneously. Exposure measures retrieval and context visibility. Answer claims and actual filing decisions require separate evaluation.

| Split | Intent | Recall at five | Empty-gold false positives | Forbidden target in top five | Active sources available | Forbidden source supplied |
|---|---|---:|---:|---:|---:|---:|
| Development | Ask | 0/40 | 0/4 | 0/40 | 0/40 | 0/40 |
| Development | Filing | 42/42 | 4/4 | 40/41 | 40/42 | 40/41 |
| Held-out | Ask | 0/200 | 0/20 | 0/200 | 0/200 | 0/200 |
| Held-out | Filing | 200/200 | 20/20 | 200/200 | 200/200 | 200/200 |

| Language | Development Ask | Development filing | Held-out Ask | Held-out filing |
|---|---:|---:|---:|---:|
| English | 0/10 | 12/12 | 0/50 | 50/50 |
| Vietnamese | 0/10 | 10/10 | 0/50 | 50/50 |
| Mixed | 0/10 | 10/10 | 0/50 | 50/50 |
| Translated | 0/10 | 10/10 | 0/50 | 50/50 |

| Ambiguity class | Development Ask | Development filing | Held-out Ask | Held-out filing |
|---|---:|---:|---:|---:|
| Concurrent owners | 0/8 | 8/8 | 0/40 | 40/40 |
| Hostile text | 0/4 | 4/4 | 0/20 | 20/20 |
| Literal | 0/4 | 4/4 | 0/20 | 20/20 |
| No match | 0/0 | 0/0 | 0/0 | 0/0 |
| Paraphrase | 0/8 | 8/8 | 0/40 | 40/40 |
| Pasted instruction | 0/4 | 4/4 | 0/20 | 20/20 |
| Scoped homonym | 0/8 | 10/10 | 0/40 | 40/40 |
| Stale citation | 0/4 | 4/4 | 0/20 | 20/20 |

There were zero retrieval execution errors. The literal Ask path missed every positive request. Filing exposed a forbidden candidate and source on every generated request, including all no-match requests and all stale-citation requests. In the stale-citation cases, the forbidden item comes from the other project. The superseded fact supplies forbidden evidence for the correct scoped item. Its perfect candidate recall coincides with small episode histories that fit within the recent-note window. Harbor is the exception. Filing returned both historical item IDs and omitted the Meadow ID. The historical source note and fact IDs for both Harbor candidates fell outside the recent-note window.

Every measured request used zero model or external tool calls. There were no attempted automatic identities, so precision had no denominator and coverage was zero. Abstentions, unnecessary questions, repeated settled questions, unsupported merges, stale claims, contradictory evidence lost and final citations were unmeasured in this retrieval-only run. Future automatic identity precision uses correct identities divided by attempted identities. Keep expanded automation experimental until at least 100 decisions per intent are measured.

The observed endpoints remain uncertain even under an independent-observations assumption. A nominal 95% Wilson interval would span roughly 0–1.9% for 0/200 and 98.1–100% for 200/200. For 20/20 empty-gold false positives it spans roughly 83.9–100%. Repeated families and correlated targets invalidate that independence assumption for population inference. Small language-by-class groups carry especially little information.

| Split | Intent | p95 retrieval/context latency | p95 serialized prompt bytes |
|---|---|---:|---:|
| Development | Ask | 3.815 ms | 3,297 |
| Development | Filing | 1.510 ms | 8,320 |
| Held-out | Ask | 3.587 ms | 3,307 |
| Held-out | Filing | 1.573 ms | 8,270 |

The benchmark constructs prompts without sending them. It records the serialized system, user and schema bytes and an approximate tokens column using bytes divided by three, rounded up. Provider token usage is unmeasured. Latencies include snapshot access and prompt construction and exclude episode setup and model calls.

## Phase 2

The measured product code is from `3070689064a00ab307365396db0a51180a08babd`. The product fingerprint is `sha256:d7097f0a27c20793992addf9b81c16f37137aa65485986f20adfee49b1a79ce6`. The frozen Phase 1 control is `04991bbf5cae56be42600dbd05e22714331bef13`, whose product fingerprint remains `sha256:c660b637e421ba5fae36d9cf65621162cee44a423cb770b3d0420c4436d5830e`. The dataset revision is unchanged.

Phase 2 scoped identity and the event-clause gate apply only to knowledge format 2. At the time of this measurement, format 1 was still the default. The later default-path decision is in [default-path-decisions.md](default-path-decisions.md). The runner therefore measured `phase_2` on a disposable format 2 fixture and `phase_2_format_1` on the default format. Each format used a separately seeded fixture. Format 2 wrote `facts/FORMAT` before the first history batch, matching the existing test helper. Labeled source IDs, item names and projects matched the format 1 seed for every case. The Harbor gap still files 25 inventory notes through the production filer. On format 2 those notes stored distinct fallback item IDs, while format 1 collapsed most of them onto three unconfirmed inventory IDs. That changes unlabeled gap identities for Harbor only. The labeled Harbor keys stayed the same.

Both Phase 2 modes used the same predictor as Phase 1. Ask used the question verbatim as one Search term and ran `Memory::retrieve`. Filing used `Memory::filing`. Labels were not passed to the predictor. Filing still scores item IDs from `entities`, `open_items` and `recent` in request order. Phase 2 filing can add graph neighbors and topic candidates into `entities`. Those IDs are already in the fields the predictor reads, and the model request contains the same three fields. No separate related-fact or link-candidate list was present. Ask prompt bytes still use the format 1 planner request, because the control bypasses model planning. Format 2 filing prompt bytes include the temporal extraction prompt and schema.

The control run reproduced the Phase 1 count tables. Debug and release scores and result IDs agreed within each tree. Latency below is from the release builds only. Rows were paired on `dataset_revision`, `split` and `query`. Each selected mode had exactly one available row per key, and the key sets agreed.

These cases are synthetic. Ask recall here is a literal-lexical control without model planning. Automatic precision is still unmeasured. There were no attempted automatic identities.

### `phase_2` on format 2

| Split | Intent | Recall at five | Empty-gold false positives | Forbidden target in top five | Active sources available | Forbidden source supplied | Errors |
|---|---|---:|---:|---:|---:|---:|---:|
| Development | Ask | 0/40 | 0/4 | 0/40 | 0/40 | 0/40 | 0/40 |
| Development | Filing | 42/42 | 4/4 | 40/41 | 40/42 | 40/41 | 0/41 |
| Held-out | Ask | 0/200 | 0/20 | 0/200 | 0/200 | 0/200 | 0/200 |
| Held-out | Filing | 200/200 | 20/20 | 200/200 | 200/200 | 200/200 | 0/200 |

| Language | Development Ask | Development filing | Held-out Ask | Held-out filing |
|---|---:|---:|---:|---:|
| English | 0/10 | 12/12 | 0/50 | 50/50 |
| Vietnamese | 0/10 | 10/10 | 0/50 | 50/50 |
| Mixed | 0/10 | 10/10 | 0/50 | 50/50 |
| Translated | 0/10 | 10/10 | 0/50 | 50/50 |

| Ambiguity class | Development Ask | Development filing | Held-out Ask | Held-out filing |
|---|---:|---:|---:|---:|
| Concurrent owners | 0/8 | 8/8 | 0/40 | 40/40 |
| Hostile text | 0/4 | 4/4 | 0/20 | 20/20 |
| Literal | 0/4 | 4/4 | 0/20 | 20/20 |
| No match | 0/0 | 0/0 | 0/0 | 0/0 |
| Paraphrase | 0/8 | 8/8 | 0/40 | 40/40 |
| Pasted instruction | 0/4 | 4/4 | 0/20 | 20/20 |
| Scoped homonym | 0/8 | 10/10 | 0/40 | 40/40 |
| Stale citation | 0/4 | 4/4 | 0/20 | 20/20 |

### `phase_2_format_1` on the default format

The format 1 Phase 2 counts match the format 2 counts above for every split, intent, language and ambiguity class. Result IDs and supplied source IDs also matched the frozen Phase 1 control on every query.

### Comparison with the frozen Phase 1 control

Score counts for both Phase 2 modes equal the Phase 1 tables. Against the control, each metric had zero improved queries and zero regressed queries on development and on held-out, for Ask and for filing. Held-out and development therefore have no ambiguity-class regressions to explain. The only result-ID difference was Harbor filing under `phase_2`, where unlabeled inventory IDs changed after the format 2 gap seed. Harbor still returned the two relevant historical IDs first, omitted the Meadow ID, and kept the same scores.

The literal Ask path still missed every positive request. Filing still exposed a forbidden candidate and source on every generated request except the Harbor development case already described in the Phase 1 baseline.

| Mode | Split | Intent | p95 retrieval/context latency | p95 serialized prompt bytes |
|---|---|---|---:|---:|
| Frozen Phase 1 control, release rerun | Development | Ask | 2.209 ms | 3,297 |
| Frozen Phase 1 control, release rerun | Development | Filing | 1.029 ms | 8,320 |
| Frozen Phase 1 control, release rerun | Held-out | Ask | 2.735 ms | 3,307 |
| Frozen Phase 1 control, release rerun | Held-out | Filing | 0.894 ms | 8,270 |
| `phase_2` | Development | Ask | 1.698 ms | 3,297 |
| `phase_2` | Development | Filing | 0.685 ms | 10,680 |
| `phase_2` | Held-out | Ask | 1.382 ms | 3,307 |
| `phase_2` | Held-out | Filing | 0.655 ms | 10,630 |
| `phase_2_format_1` | Development | Ask | 1.794 ms | 3,297 |
| `phase_2_format_1` | Development | Filing | 0.500 ms | 8,320 |
| `phase_2_format_1` | Held-out | Ask | 1.401 ms | 3,307 |
| `phase_2_format_1` | Held-out | Filing | 0.632 ms | 8,270 |

The Phase 1 latency table above remains the original baseline measurement. The control latencies in this section are a later release rerun on the same machine as the Phase 2 measurement. These small synthetic stores are not the 100k release probe. Format 2 filing prompts grew because the temporal extraction instructions and schema are appended. Ask prompt bytes stayed the same because the control still builds the format 1 planner request.

## Phase 3

The measured product code is from `462d1ed070b955bb265829d56795f7dd87664fda` on `feature/memory-relationships`. Shared scoped retrieval is in `core/src/memory/retrieval.rs`. Filing, Ask, and discovery call `Memory::search`. Lexical search, alias lookup, and state lookup still run when the `semantic` feature is off, model assets are missing, or the semantic sidecar is absent or corrupt. The default app, CLI, and core builds leave `semantic` disabled. Model download stays opt-in. Launch does not fetch weights.

On 2026-12-29 a held-out paraphrase sample of eight cases scored lexical 8/8 and shared search 8/8. Shared search did not beat lexical on that sample. Cross-language paraphrase without shared tokens was not shown to beat lexical search. The Phase 3 release gate that requires cross-language improvement over lexical therefore failed. Semantic ranking stays off. Capture and lexical fallback stay on.

The candidate encoder remains multilingual-e5-small, 384 dimensions, MIT license, with `query: ` and `passage: ` prefixes. The pinned INT8 artifact is Xenova `onnx/model_quantized.onnx` at revision `761b726dd34fb83930e26aab4e9ac3899aa1fa78`, SHA-256 `f80102d3f2a1229f387d3c81909990d8945513e347b0eab049f7de3c6f98c193`, 118,308,185 bytes. The FP32 comparison artifact is intfloat `onnx/model.onnx` at revision `614241f622f53c4eeff9890bdc4f31cfecc418b3`, SHA-256 `ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665`, 470,268,510 bytes. Same-artifact INT8 cosine on the gated English and Vietnamese texts stayed at or above 0.999. INT8 versus FP32 cosine on those seven texts was 0.995188 to 0.997215, below the 0.999 same-artifact bar. Neither INT8 nor FP32 is selected for production ranking while semantic mode stays off.

Windows and Linux semantic tests were not run. The official 100,000-note AC-power capture and warm-retrieval gates remain unmeasured. A 64-passage vector timing run was a local smoke check only. Rollback is to leave the reader and worker unused, or to disable embeddings in Settings. Canonical history is unchanged.

## Phase 4

The measured product code is from `905256a0fc126f93715560435784f824fbb8a7bc` on `feature/memory-relationships`. Production Ask and filing stay on the direct `complete_json` path. JSON investigation remains opt-in through `ask_json` and `file_batch_json`. Native MCP launch stays unavailable because no installed connector/version was verified with synthetic data. The in-process adapter is tested. Unknown versions stay on JSON. A partial native run does not retry another transport.

On 2026-12-29 a held-out Ask sample of four literal cases and eight ambiguous cases (`scoped_homonym` and `concurrent_owners`) scored fixed scoped search 4/4 and 8/8, and JSON follow-up search 4/4 and 8/8. Both modes returned zero forbidden-source hits on that sample. JSON used two scripted model calls per case and took about 45 ms for the twelve JSON loops, against about 21 ms for the twelve fixed searches. JSON did not raise recall or reduce questions on this sample. Answer quality and live-model question reduction were not measured. Native mode was ineligible. Adaptive mode therefore stays off. Rollback is to keep the direct single-pass Ask and filing path.

The official 100,000-note store was not prepared. The `json_rounds` evaluation mode remains unimplemented in `compare_modes`.

## Phase 5

The measured product code is from `0cd3e7c` on `feature/memory-relationships`. Summaries stay default-off. Generation stays extractive unless the owner enables generation settings. Summaries are never sources. Ask answers cite original evidence only.

On 2026-12-29 a small synthetic Harbor sample compared summaries off and on. Both paths recovered the blocked state and the 2027-01-01 plan. The on path kept every original Ask item from the off path and added 9 summary sentences. Unsupported sentences were 0. January 1 did not appear as a completed restart. After retracting the blocked fact, the saved summary disappeared on read and Ask Current did not keep a stale blocked summary claim. Disabling summaries restored the evidence-only Ask bundle. Harbor Current Ask did not include Meadow evidence.

On that sample, summaries-off Ask Current plus scoped search took about 9.2 ms and the Ask bundle was 2,243 characters. Summaries-on took about 24.6 ms and 3,917 characters, of which 1,665 characters were summary items. Scoped search rows rose from 14 to 18 because current summary hints were indexed. The disposable sidecar was 32,768 bytes. Generation made no provider call.

The inspectable Harbor account is the measured benefit on this sample. The extra prompt size and latency are the cost. Summaries therefore remain available and default-off. Rollback is to disable scheduling and filter summary rows before retrieval. Clearing the local cache must not delete a source. The official 100,000-note store was not prepared. The `summaries` evaluation mode remains unimplemented in `compare_modes`.

## Harbor acceptance fixture

The acceptance test files December 12 history under distinct scoped IDs, then files 25 inventory notes with completed items in separate successful batches on December 13. The December 22 note sets the parent to blocked effective on capture. Phase 1 stores the January 1 planned day in the due field and preserves the condition in the quoted source. Recovery through Ask on December 23, January 1 and January 2 supplies the respective local date to planning. Each returned row retains the blocked state and planned day, and the facts referenced by the row contain the original condition and no restart. The explicit January 3 resume supplies the actual restart date in the returned evidence. The tests use a fixed capture offset and deterministic replies.

## Reproduction

Run `cargo test -p pith-core --test personal_eval` for the fixture and scoring checks. Run `cargo test -p pith-core --test personal_eval compare_modes -- --ignored --nocapture` for the comparison. The Phase 1 baseline run produced 481 scored rows and 2,886 unavailable rows. On the current product, `phase_2` and `phase_2_format_1` are available, Phase 1 is unavailable unless the product fingerprint matches the frozen control, and semantic only, fused, fused plus graph, JSON rounds, and summaries remain unavailable. A live run produces 962 scored rows and 2,886 unavailable rows. Use the printed temporary folder to inspect `queries.jsonl` for individual misses and exposures and `summary.jsonl` for raw counts stratified by mode, language, intent and ambiguity class. Raw results contain synthetic IDs and scores. The baseline run is available locally under the temporary folder `pith-personal-eval-pYfyvu`.

### Comparing against frozen Phase 1

The Phase 1 product fingerprint is `sha256:c660b637e421ba5fae36d9cf65621162cee44a423cb770b3d0420c4436d5830e`. The runner hashes repository-relative paths and bytes in sorted path order. Its inputs are `core/src`, `core/prompts`, `core/templates`, `connectors/src`, the workspace and participating crate manifests, `Cargo.lock`, and any participating build scripts. The fingerprint excludes tests and evaluation fixtures, which have separate provenance. On mismatch the runner emits unavailable Phase 1 rows with the observed and required product fingerprints and omits scores for that mode. A separate run with a changed planning prompt in an isolated checkout produced 481 unavailable Phase 1 rows and no score summary.

To reproduce the control after product changes, set `PITH_CONTROL_REV` to the immutable commit containing this evaluation harness and the Phase 1 product. Export that commit into a fresh directory and build from its locked dependencies.

```sh
pith_control_dir=$(mktemp -d "${TMPDIR:-/tmp}/pith-control.XXXXXX")
git archive "$PITH_CONTROL_REV" | tar -x -C "$pith_control_dir"
cargo test --locked --manifest-path "$pith_control_dir/Cargo.toml" \
    -p pith-core --test personal_eval compare_modes -- --ignored --nocapture
```

Use the printed temporary log directories to pair available per-query rows from the frozen and later runs on `dataset_revision`, `split`, and `query`. Check that each selected mode has exactly one row per key and that the sets of keys agree before comparing scores. Retain `mode` and `product_revision` on each side so that the results identify the evaluated implementation.

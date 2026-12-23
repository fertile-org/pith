# Bilingual memory evaluation

The synthetic dataset was reviewed by a second reader and frozen at Git revision `07b1623c4598798853b7f285054704e6d505bc07` before scoring. The fixture digest is `sha256:d01528860a3badcf34c7e35f38a12018f2a4ac3f402f0d6868575f3820f89e90`. The generator and reviewed label rules are in [fixtures/memory/v1](../../../fixtures/memory/v1). Regenerating the JSONL files with `python3 fixtures/memory/v1/generate.py` should reproduce the frozen bytes.

The development split contains 40 Ask requests and 41 filing requests, including Topup. The held-out split contains 200 requests per intent and 50 per language per intent. There are 160 uniquely resolvable held-out requests per intent, 20 concurrent-owner requests with two relevant targets, and 20 no-match requests. Projects and paraphrase families are disjoint across splits. Labels come from the generated episode history and scenario rules before retrieval. The second review checked the rules and a sample of generated rows, including the superseded status on the same scoped identity. The episodes share templates and domains within each split. The rule-generated labels and sampled review leave the requested minimum of 200 independently labeled held-out requests per intent unmet. These counts establish regression coverage on synthetic cases, with limited evidence about generalization to independently authored requests or owner data.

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

There were zero retrieval execution errors. The literal Ask path missed every positive request. Filing exposed a forbidden candidate and source on every generated request, including all no-match requests and all stale-citation requests. In the stale-citation cases, the forbidden item comes from the other project. The superseded fact supplies forbidden evidence for the correct scoped item. Its perfect candidate recall coincides with small episode histories that fit within the recent-note window. Topup is the exception. Filing returned both historical item IDs and omitted the Gift ID. The historical source note and fact IDs for both Topup candidates fell outside the recent-note window.

Every measured request used zero model or external tool calls. There were no attempted automatic identities, so precision had no denominator and coverage was zero. Abstentions, unnecessary questions, repeated settled questions, unsupported merges, stale claims, contradictory evidence lost and final citations were unmeasured in this retrieval-only run. Future automatic identity precision uses correct identities divided by attempted identities. Keep expanded automation experimental until at least 100 decisions per intent are measured.

The observed endpoints remain uncertain even under an independent-observations assumption. A nominal 95% Wilson interval would span roughly 0–1.9% for 0/200 and 98.1–100% for 200/200. For 20/20 empty-gold false positives it spans roughly 83.9–100%. Repeated families and correlated targets invalidate that independence assumption for population inference. Small language-by-class groups carry especially little information.

| Split | Intent | p95 retrieval/context latency | p95 serialized prompt bytes |
|---|---|---:|---:|
| Development | Ask | 3.815 ms | 3,297 |
| Development | Filing | 1.510 ms | 8,320 |
| Held-out | Ask | 3.587 ms | 3,307 |
| Held-out | Filing | 1.573 ms | 8,270 |

The benchmark constructs prompts without sending them. It records the serialized system, user and schema bytes and an approximate tokens column using bytes divided by three, rounded up. Provider token usage is unmeasured. Latencies include snapshot access and prompt construction and exclude episode setup and model calls.

## Topup acceptance fixture

The acceptance test files December 12 history under distinct scoped IDs, then files 25 inventory notes with completed items in separate successful batches on December 13. The December 22 note sets the parent to blocked effective on capture. Phase 1 stores the January 1 planned day in the due field and preserves the condition in the quoted source. Recovery through Ask on December 23, January 1 and January 2 supplies the respective local date to planning. Each returned row retains the blocked state and planned day, and the facts referenced by the row contain the original condition and no restart. The explicit January 3 resume supplies the actual restart date in the returned evidence. The tests use a fixed capture offset and deterministic replies.

## Reproduction

Run `cargo test -p pith-core --test personal_eval` for the fixture and scoring checks. Run `cargo test -p pith-core --test personal_eval compare_modes -- --ignored --nocapture` for the comparison. The baseline run produced 481 scored rows and 2,886 unavailable rows. Phase 2, semantic only, fused, fused plus graph, JSON rounds, and summaries were unavailable. Use the printed temporary folder to inspect `queries.jsonl` for individual misses and exposures and `summary.jsonl` for raw counts stratified by language, intent and ambiguity class. Raw results contain synthetic IDs and scores. The baseline run is available locally under the temporary folder `pith-personal-eval-pYfyvu`.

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

//! Vector sidecar and exact cosine comparison.

#[cfg_attr(not(feature = "semantic"), allow(dead_code))]
fn cosine(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(u, v)| u * v).sum::<f32>();
    let score = dot(a, b) / (dot(a, a) * dot(b, b)).sqrt();
    score.is_finite().then_some(score)
}

/// Device-local sidecar path. Index replacement rewrites `index.sqlite` only.
pub fn sidecar_path(kb: &crate::kb::Kb) -> std::path::PathBuf {
    kb.pith_dir().join("semantic.sqlite")
}

/// Summary vectors stay hidden unless the stored revision is still current.
pub fn keep_summary_hit(kb: &crate::kb::Kb, object_id: &str, revision: &str) -> bool {
    if !crate::summaries::is_summary_id(object_id) {
        return true;
    }
    crate::summaries::semantic_visible(kb, object_id, revision).unwrap_or(false)
}

#[cfg(feature = "semantic")]
mod engine {
    use super::{cosine, sidecar_path};
    use crate::semantic::DIMENSIONS;
    use anyhow::{anyhow, bail, Context, Result};
    use rusqlite::{params, Connection, OptionalExtension};
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    const SCHEMA: &str = "
CREATE TABLE generations(generation_id INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, model TEXT, tokenizer TEXT, prep TEXT,
  dims INTEGER CHECK(dims=384), active INTEGER NOT NULL CHECK(active IN (0,1)));
CREATE UNIQUE INDEX one_active ON generations(active) WHERE active=1;
CREATE TABLE passages(rowid INTEGER PRIMARY KEY, generation TEXT REFERENCES generations(id),
  object_id TEXT, revision TEXT, part INTEGER, project TEXT, start_byte INTEGER, end_byte INTEGER,
  UNIQUE(generation,object_id,revision,part));
CREATE VIRTUAL TABLE vectors USING vec0(generation_id INTEGER PARTITION KEY,
  embedding float[384] distance_metric=cosine);
";

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct GenerationSpec {
        pub id: String,
        pub model: String,
        pub tokenizer: String,
        pub prep: String,
    }

    #[derive(Debug, Clone)]
    pub struct Passage {
        pub object_id: String,
        pub revision: String,
        pub part: i64,
        pub project: Option<String>,
        pub start_byte: i64,
        pub end_byte: i64,
        pub embedding: Vec<f32>,
    }

    pub struct VectorReader {
        conn: Connection,
        path: PathBuf,
    }

    pub fn passage_id(object_id: &str, part: i64) -> String {
        format!("{object_id}#{part}")
    }

    fn register_sqlite_vec() -> Result<()> {
        static REGISTERED: OnceLock<std::result::Result<(), String>> = OnceLock::new();
        REGISTERED
            .get_or_init(|| unsafe {
                let init: rusqlite::auto_extension::RawAutoExtension =
                    std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ());
                rusqlite::auto_extension::register_auto_extension(init)
                    .map_err(|err| err.to_string())
            })
            .clone()
            .map_err(|err| anyhow!("sqlite-vec registration failed: {err}"))
    }

    fn blob(values: &[f32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(values.len() * 4);
        for value in values {
            out.extend_from_slice(&value.to_ne_bytes());
        }
        out
    }

    fn from_blob(bytes: &[u8]) -> Result<Vec<f32>> {
        anyhow::ensure!(
            bytes.len() == DIMENSIONS * 4,
            "vector blob has {} bytes, expected {}",
            bytes.len(),
            DIMENSIONS * 4
        );
        Ok(bytes
            .chunks_exact(4)
            .map(|chunk| f32::from_ne_bytes(chunk.try_into().unwrap()))
            .collect())
    }

    fn validate_vector(values: &[f32]) -> Result<()> {
        anyhow::ensure!(
            values.len() == DIMENSIONS,
            "embedding has {} dimensions, expected {DIMENSIONS}",
            values.len()
        );
        anyhow::ensure!(
            values.iter().all(|x| x.is_finite()),
            "embedding contains a non-finite value"
        );
        Ok(())
    }

    fn rank(mut hits: Vec<(String, f32)>, limit: usize) -> Vec<(String, f32)> {
        hits.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        hits.truncate(limit);
        hits
    }

    fn open_conn(path: &Path) -> Result<Connection> {
        register_sqlite_vec()?;
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let enabled: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        anyhow::ensure!(enabled == 1, "foreign keys are disabled");
        Ok(conn)
    }

    impl VectorReader {
        pub fn create(kb: &crate::kb::Kb) -> Result<Self> {
            std::fs::create_dir_all(kb.pith_dir())?;
            Self::create_at(&sidecar_path(kb))
        }

        pub fn create_at(path: &Path) -> Result<Self> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let conn = open_conn(path)?;
            let exists: bool = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='generations'",
                [],
                |r| r.get::<_, i64>(0).map(|n| n > 0),
            )?;
            if !exists {
                conn.execute_batch(SCHEMA)
                    .context("creating semantic sidecar schema")?;
            }
            let reader = Self {
                conn,
                path: path.to_path_buf(),
            };
            reader.verify_engine()?;
            Ok(reader)
        }

        pub fn open(kb: &crate::kb::Kb) -> Result<Self> {
            Self::open_at(&sidecar_path(kb))
        }

        pub fn open_at(path: &Path) -> Result<Self> {
            anyhow::ensure!(
                path.try_exists()?,
                "missing semantic sidecar {}",
                path.display()
            );
            let conn = open_conn(path)?;
            let reader = Self {
                conn,
                path: path.to_path_buf(),
            };
            reader.verify_engine()?;
            reader.verify_schema()?;
            Ok(reader)
        }

        pub fn path(&self) -> &Path {
            &self.path
        }

        fn verify_engine(&self) -> Result<()> {
            let version: String = self
                .conn
                .query_row("SELECT vec_version()", [], |r| r.get(0))
                .context("sqlite-vec is not registered on this connection")?;
            anyhow::ensure!(
                version.starts_with('v'),
                "unexpected sqlite-vec version {version}"
            );
            Ok(())
        }

        fn verify_schema(&self) -> Result<()> {
            let sql: String = self.conn.query_row(
                "SELECT sql FROM sqlite_master WHERE name='vectors'",
                [],
                |r| r.get(0),
            )?;
            anyhow::ensure!(
                sql.to_ascii_lowercase().contains("partition key"),
                "vectors table is missing generation partition keys"
            );
            Ok(())
        }

        pub fn sqlite_version(&self) -> Result<String> {
            Ok(self
                .conn
                .query_row("SELECT sqlite_version()", [], |r| r.get(0))?)
        }

        pub fn vec_version(&self) -> Result<String> {
            Ok(self
                .conn
                .query_row("SELECT vec_version()", [], |r| r.get(0))?)
        }

        pub fn put_generation(&mut self, spec: &GenerationSpec, active: bool) -> Result<i64> {
            anyhow::ensure!(!spec.id.is_empty(), "generation id is empty");
            anyhow::ensure!(!spec.model.is_empty(), "generation model is empty");
            anyhow::ensure!(!spec.tokenizer.is_empty(), "generation tokenizer is empty");
            anyhow::ensure!(!spec.prep.is_empty(), "generation prep is empty");
            let tx = self.conn.transaction()?;
            if active {
                tx.execute("UPDATE generations SET active=0 WHERE active=1", [])?;
            }
            tx.execute(
                "INSERT INTO generations(id, model, tokenizer, prep, dims, active)
                 VALUES (?1, ?2, ?3, ?4, 384, ?5)
                 ON CONFLICT(id) DO UPDATE SET model=excluded.model, tokenizer=excluded.tokenizer,
                   prep=excluded.prep, dims=excluded.dims, active=excluded.active",
                params![
                    spec.id,
                    spec.model,
                    spec.tokenizer,
                    spec.prep,
                    active as i64
                ],
            )?;
            let generation_id: i64 = tx.query_row(
                "SELECT generation_id FROM generations WHERE id=?1",
                [&spec.id],
                |r| r.get(0),
            )?;
            tx.commit()?;
            Ok(generation_id)
        }

        pub fn set_active(&mut self, generation: &str) -> Result<()> {
            self.validate_generation(generation)?;
            let tx = self.conn.transaction()?;
            tx.execute("UPDATE generations SET active=0 WHERE active=1", [])?;
            let changed =
                tx.execute("UPDATE generations SET active=1 WHERE id=?1", [generation])?;
            anyhow::ensure!(changed == 1, "unknown generation {generation}");
            tx.commit()?;
            Ok(())
        }

        pub fn put_passage(&mut self, generation: &str, passage: &Passage) -> Result<i64> {
            validate_vector(&passage.embedding)?;
            anyhow::ensure!(!passage.object_id.is_empty(), "passage object_id is empty");
            anyhow::ensure!(!passage.revision.is_empty(), "passage revision is empty");
            let generation_id = self.validate_generation(generation)?;
            let tx = self.conn.transaction()?;
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT rowid FROM passages WHERE generation=?1 AND object_id=?2 AND revision=?3 AND part=?4",
                    params![generation, passage.object_id, passage.revision, passage.part],
                    |r| r.get(0),
                )
                .optional()?;
            let rowid = if let Some(rowid) = existing {
                tx.execute(
                    "UPDATE passages SET project=?1, start_byte=?2, end_byte=?3 WHERE rowid=?4",
                    params![passage.project, passage.start_byte, passage.end_byte, rowid],
                )?;
                tx.execute("DELETE FROM vectors WHERE rowid=?1", [rowid])?;
                rowid
            } else {
                tx.execute(
                    "INSERT INTO passages(generation, object_id, revision, part, project, start_byte, end_byte)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        generation,
                        passage.object_id,
                        passage.revision,
                        passage.part,
                        passage.project,
                        passage.start_byte,
                        passage.end_byte
                    ],
                )?;
                tx.last_insert_rowid()
            };
            tx.execute(
                "INSERT INTO vectors(rowid, generation_id, embedding) VALUES (?1, ?2, ?3)",
                params![rowid, generation_id, blob(&passage.embedding)],
            )?;
            tx.commit()?;
            Ok(rowid)
        }

        pub fn active_generation(&self) -> Result<Option<String>> {
            Ok(self
                .conn
                .query_row("SELECT id FROM generations WHERE active=1", [], |r| {
                    r.get(0)
                })
                .optional()?)
        }

        pub fn ensure_generation(&mut self, spec: &GenerationSpec) -> Result<i64> {
            anyhow::ensure!(!spec.id.is_empty(), "generation id is empty");
            if let Ok(id) = self.validate_generation(&spec.id) {
                return Ok(id);
            }
            self.put_generation(spec, false)
        }

        pub fn object_revision(&self, generation: &str, object_id: &str) -> Result<Option<String>> {
            Ok(self
                .conn
                .query_row(
                    "SELECT revision FROM passages WHERE generation=?1 AND object_id=?2 LIMIT 1",
                    params![generation, object_id],
                    |r| r.get(0),
                )
                .optional()?)
        }

        pub fn remove_object(&mut self, generation: &str, object_id: &str) -> Result<()> {
            let tx = self.conn.transaction()?;
            let mut stmt =
                tx.prepare("SELECT rowid FROM passages WHERE generation=?1 AND object_id=?2")?;
            let rowids: Vec<i64> = stmt
                .query_map(params![generation, object_id], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            drop(stmt);
            for rowid in rowids {
                tx.execute("DELETE FROM vectors WHERE rowid=?1", [rowid])?;
                tx.execute("DELETE FROM passages WHERE rowid=?1", [rowid])?;
            }
            tx.commit()?;
            Ok(())
        }

        pub fn remove_superseded(
            &mut self,
            generation: &str,
            object_id: &str,
            keep_revision: &str,
        ) -> Result<()> {
            let tx = self.conn.transaction()?;
            let mut stmt = tx.prepare(
                "SELECT rowid FROM passages WHERE generation=?1 AND object_id=?2 AND revision!=?3",
            )?;
            let rowids: Vec<i64> = stmt
                .query_map(params![generation, object_id, keep_revision], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            drop(stmt);
            for rowid in rowids {
                tx.execute("DELETE FROM vectors WHERE rowid=?1", [rowid])?;
                tx.execute("DELETE FROM passages WHERE rowid=?1", [rowid])?;
            }
            tx.commit()?;
            Ok(())
        }

        pub fn delete_passage(
            &mut self,
            generation: &str,
            object_id: &str,
            revision: &str,
            part: i64,
        ) -> Result<()> {
            let tx = self.conn.transaction()?;
            let rowid: i64 = tx.query_row(
                "SELECT rowid FROM passages WHERE generation=?1 AND object_id=?2 AND revision=?3 AND part=?4",
                params![generation, object_id, revision, part],
                |r| r.get(0),
            )?;
            tx.execute("DELETE FROM vectors WHERE rowid=?1", [rowid])?;
            tx.execute("DELETE FROM passages WHERE rowid=?1", [rowid])?;
            tx.commit()?;
            Ok(())
        }

        fn validate_generation(&self, generation: &str) -> Result<i64> {
            let row: Option<(i64, Option<String>, Option<String>, Option<String>, i64)> = self
                .conn
                .query_row(
                    "SELECT generation_id, model, tokenizer, prep, dims FROM generations WHERE id=?1",
                    [generation],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            let Some((generation_id, model, tokenizer, prep, dims)) = row else {
                bail!("unknown generation {generation}");
            };
            anyhow::ensure!(
                dims == DIMENSIONS as i64,
                "generation {generation} has dims {dims}"
            );
            anyhow::ensure!(
                model.as_deref().is_some_and(|s| !s.is_empty()),
                "generation {generation} is missing model"
            );
            anyhow::ensure!(
                tokenizer.as_deref().is_some_and(|s| !s.is_empty()),
                "generation {generation} is missing tokenizer"
            );
            anyhow::ensure!(
                prep.as_deref().is_some_and(|s| !s.is_empty()),
                "generation {generation} is missing prep"
            );
            Ok(generation_id)
        }

        fn load_embedding(&self, rowid: i64, generation_id: i64) -> Result<Vec<f32>> {
            let bytes: Vec<u8> = self.conn.query_row(
                "SELECT embedding FROM vectors WHERE rowid=?1 AND generation_id=?2",
                params![rowid, generation_id],
                |r| r.get(0),
            )?;
            let values = from_blob(&bytes)?;
            validate_vector(&values)?;
            Ok(values)
        }

        fn passage_row(
            &self,
            rowid: i64,
            generation: &str,
            project: Option<&str>,
        ) -> Result<Option<(String, String, i64, Option<String>)>> {
            let row: Option<(String, String, String, i64, Option<String>)> = self
                .conn
                .query_row(
                    "SELECT generation, object_id, revision, part, project FROM passages WHERE rowid=?1",
                    [rowid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            let Some((stored_generation, object_id, revision, part, stored_project)) = row else {
                return Ok(None);
            };
            if stored_generation != generation || revision.is_empty() || object_id.is_empty() {
                return Ok(None);
            }
            if let Some(want) = project {
                if stored_project.as_deref() != Some(want) {
                    return Ok(None);
                }
            }
            Ok(Some((object_id, revision, part, stored_project)))
        }

        /// Exact scoped cosine. This is the oracle for sqlite-vec comparisons.
        pub fn exact_nearest(
            &self,
            generation: &str,
            query: &[f32],
            project: Option<&str>,
            limit: usize,
        ) -> Result<Vec<(String, f32)>> {
            validate_vector(query)?;
            let generation_id = self.validate_generation(generation)?;
            if limit == 0 {
                return Ok(Vec::new());
            }
            let mut stmt = if project.is_some() {
                self.conn.prepare(
                    "SELECT rowid, object_id, revision, part FROM passages
                     WHERE generation=?1 AND project=?2",
                )?
            } else {
                self.conn.prepare(
                    "SELECT rowid, object_id, revision, part FROM passages WHERE generation=?1",
                )?
            };
            let mut rows = if let Some(project) = project {
                stmt.query(params![generation, project])?
            } else {
                stmt.query(params![generation])?
            };
            let mut hits = Vec::new();
            while let Some(row) = rows.next()? {
                let rowid: i64 = row.get(0)?;
                let object_id: String = row.get(1)?;
                let revision: String = row.get(2)?;
                let part: i64 = row.get(3)?;
                if object_id.is_empty() || revision.is_empty() {
                    continue;
                }
                if self.passage_row(rowid, generation, project)?.is_none() {
                    continue;
                }
                let embedding = match self.load_embedding(rowid, generation_id) {
                    Ok(values) => values,
                    Err(_) => continue,
                };
                if let Some(score) = cosine(query, &embedding) {
                    hits.push((passage_id(&object_id, part), score));
                }
            }
            Ok(rank(hits, limit))
        }

        /// Candidate nearest neighbours. Unfiltered queries use partitioned sqlite-vec
        /// KNN. Project filters use an exact scoped scan so a global top-k cannot
        /// drop the only in-scope neighbour.
        pub fn nearest(
            &self,
            generation: &str,
            query: &[f32],
            project: Option<&str>,
            limit: usize,
        ) -> Result<Vec<(String, f32)>> {
            if project.is_some() {
                return self.exact_nearest(generation, query, project, limit);
            }
            validate_vector(query)?;
            let generation_id = self.validate_generation(generation)?;
            if limit == 0 {
                return Ok(Vec::new());
            }
            let mut stmt = self.conn.prepare(
                "SELECT rowid, distance FROM vectors
                 WHERE embedding MATCH ?1 AND k = ?2 AND generation_id = ?3",
            )?;
            let knn = stmt.query_map(params![blob(query), limit as i64, generation_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f32>(1)?))
            })?;
            let mut hits = Vec::new();
            for row in knn {
                let (rowid, _distance) = row?;
                let Some((object_id, revision, part, _)) =
                    self.passage_row(rowid, generation, None)?
                else {
                    continue;
                };
                if revision.is_empty() {
                    continue;
                }
                let embedding = match self.load_embedding(rowid, generation_id) {
                    Ok(values) => values,
                    Err(_) => continue,
                };
                if let Some(score) = cosine(query, &embedding) {
                    hits.push((passage_id(&object_id, part), score));
                }
            }
            Ok(rank(hits, limit))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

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
                end_byte: 8,
                embedding,
            }
        }

        #[test]
        fn sqlite_vec_registers_without_load_extension() {
            let dir = tempfile::tempdir().unwrap();
            let reader = VectorReader::create_at(&dir.path().join("semantic.sqlite")).unwrap();
            assert!(reader.vec_version().unwrap().starts_with('v'));
            assert!(!reader.sqlite_version().unwrap().is_empty());
        }

        #[test]
        fn partitioned_knn_matches_exact_oracle() {
            let dir = tempfile::tempdir().unwrap();
            let mut reader = VectorReader::create_at(&dir.path().join("semantic.sqlite")).unwrap();
            reader.put_generation(&spec("g1"), true).unwrap();
            reader
                .put_passage("g1", &passage("meadow-a", "meadow", unit(0, 0.05)))
                .unwrap();
            reader
                .put_passage("g1", &passage("harbor-a", "harbor", unit(1, 0.0)))
                .unwrap();
            let query = unit(0, 0.0);
            let knn = reader.nearest("g1", &query, None, 2).unwrap();
            let oracle = reader.exact_nearest("g1", &query, None, 2).unwrap();
            assert_eq!(
                knn.iter().map(|h| &h.0).collect::<Vec<_>>(),
                oracle.iter().map(|h| &h.0).collect::<Vec<_>>()
            );
            for (got, want) in knn.iter().zip(&oracle) {
                assert!((got.1 - want.1).abs() < 1e-5, "{got:?} vs {want:?}");
            }
        }
    }
}

#[cfg(feature = "semantic")]
pub use engine::{passage_id, GenerationSpec, Passage, VectorReader};

#[test]
fn compatible_vectors() {
    assert_eq!(cosine(&[1., 0.], &[1., 0.]), Some(1.));
    assert_eq!(cosine(&[1.], &[1., 0.]), None);
    assert_eq!(cosine(&[f32::NAN], &[1.]), None);
}

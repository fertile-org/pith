//! Globally unique ids: a prefix plus 64 random bits in lowercase base32.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use std::fmt;

const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(s: impl Into<String>) -> Self {
                Self(s.into())
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_type!(NoteId);
id_type!(FactId);
id_type!(BatchId);
id_type!(EntityId);

/// 64 random bits as 13 base32 characters (65 bits of room, top bit unused).
fn random_suffix() -> String {
    let mut n: u64 = rand::random();
    let mut out = [0u8; 13];
    for slot in out.iter_mut().rev() {
        *slot = ALPHABET[(n & 31) as usize];
        n >>= 5;
    }
    String::from_utf8(out.to_vec()).expect("ascii")
}

pub fn new_note_id(at: NaiveDateTime) -> NoteId {
    NoteId(format!("n_{}_{}", at.format("%Y%m%d%H%M%S"), random_suffix()))
}

pub fn new_fact_id() -> FactId {
    FactId(format!("f_{}", random_suffix()))
}

pub fn new_batch_id() -> BatchId {
    BatchId(format!("b_{}", random_suffix()))
}

/// Device id `d_<13 base32>`, created once per machine.
pub fn new_device_id() -> String {
    format!("d_{}", random_suffix())
}

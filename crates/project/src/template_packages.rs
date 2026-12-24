//! Project-owned originals. The opaque source is retained once per digest even
//! if the installed copy is removed. Reopening a project never executes or
//! extracts package bytes, and native layers can render independently.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt, sync::Arc};

const MAX_SOURCE: usize = 64 << 20;
// Leave at least half of the 256 MiB project budget for other data.
const MAX_ENCODED: usize = 128 << 20;
const MAX_COUNT: usize = 4096;

pub fn package_id(data: &[u8]) -> String {
    format!("mogrt:{:x}", Sha256::digest(data))
}

/// Base64 strings are shared across history snapshots and omitted when empty.
#[derive(Clone, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Packages(BTreeMap<String, Arc<str>>);

impl fmt::Debug for Packages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Packages").field("count", &self.0.len()).finish()
    }
}

impl Packages {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    pub fn original(&self, id: &str) -> Option<Vec<u8>> {
        STANDARD.decode(self.0.get(id)?.as_bytes()).ok()
    }

    /// Check identity before attaching a source read from the library.
    pub fn retain_source(&mut self, id: &str, data: &[u8]) -> Result<(), &'static str> {
        if data.is_empty() || data.len() > MAX_SOURCE || package_id(data) != id {
            return Err("The template source changed. Install it again.");
        }
        if self.contains(id) {
            return Ok(());
        }
        if self.0.len() >= MAX_COUNT || self.0.values().map(|s| s.len()).sum::<usize>() + data.len().div_ceil(3) * 4 > MAX_ENCODED {
            return Err("The project template storage limit was reached.");
        }
        self.0.insert(id.to_owned(), STANDARD.encode(data).into());
        Ok(())
    }
}

impl<'de> Deserialize<'de> for Packages {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let table = BTreeMap::<String, Arc<str>>::deserialize(d)?;
        let mut remaining = MAX_ENCODED;
        if table.len() > MAX_COUNT {
            return Err(D::Error::custom("too many template packages"));
        }
        for (id, encoded) in &table {
            if encoded.is_empty() || encoded.len() > remaining.min(MAX_SOURCE.div_ceil(3) * 4) {
                return Err(D::Error::custom("invalid template package size"));
            }
            remaining -= encoded.len();
            let bytes = STANDARD.decode(encoded.as_bytes()).map_err(|_| D::Error::custom("bad template package encoding"))?;
            if bytes.len() > MAX_SOURCE || package_id(&bytes) != *id {
                return Err(D::Error::custom("template package digest mismatch"));
            }
        }
        Ok(Self(table))
    }
}

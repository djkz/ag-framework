//! Engine blob gate: policy-checked uploads staged in `c1_staged_blobs`,
//! and scoped downloads authorized through `read_{relation}` views.
use super::{Db, Error};
use crate::{Policy, StagedBlobId};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How a `BlobStore` serves an authorized download.
#[derive(Debug, PartialEq, Eq)]
pub enum BlobDownload {
    /// Redirect to a short-lived presigned URL (e.g. S3/R2/GCS).
    Redirect(String),
    /// Stream raw bytes directly (default local dev/test FS store).
    Bytes {
        mime: String,
        filename: String,
        data: Vec<u8>,
    },
}

/// Pluggable object storage behind the C1 blob gate.
pub trait BlobStore: Send + Sync + 'static {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), Error>;
    fn delete(&self, key: &str) -> Result<(), Error>;
    fn download_url(&self, key: &str, filename: &str, mime: &str) -> Result<BlobDownload, Error>;
}

/// Upload policy checked BEFORE buffering request body bytes.
#[derive(Clone, Copy)]
pub struct BlobPolicy<A: 'static> {
    pub name: &'static str,
    pub policy: Policy<A>,
    pub max_bytes: u64,
    pub allowed_mimes: &'static [&'static str],
}

/// Scoped read view authorizing `GET /p/{alias}/{target}/blobs/{relation}/{id}`.
/// The view `read_{relation}` must expose `storage_key`, `filename`, and `mime`.
#[derive(Clone, Copy, Debug)]
pub struct BlobRead<A: 'static> {
    pub relation: &'static str,
    pub requires: Option<A>,
}

/// Metadata returned when an app claims a staged blob inside a transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimedBlob {
    pub storage_key: String,
    pub mime: String,
    pub bytes: i64,
    pub sha256: String,
}

/// Atomically consume a staged blob owned by `(target, actor)` under `policy`.
/// Exposed to applications exclusively via `Grant::claim_blob` so target/actor cannot be spoofed.
pub(crate) async fn claim_staged_blob(
    tx: &Db<'_>,
    target: Uuid,
    actor: Uuid,
    id: StagedBlobId,
    policy: &str,
) -> Result<Option<ClaimedBlob>, Error> {
    let row = tx
        .query_opt(
            "DELETE FROM c1_staged_blobs
             WHERE target_id=$1 AND id=$2 AND actor_id=$3 AND policy=$4
             RETURNING storage_key, mime, bytes, sha256",
            &[&target, &id.0, &actor, &policy],
        )
        .await?;
    Ok(row.map(|r| ClaimedBlob {
        storage_key: r.get(0),
        mime: r.get(1),
        bytes: r.get(2),
        sha256: r.get(3),
    }))
}

/// Delete unclaimed staged blobs older than `max_age` from `c1_staged_blobs`
/// and remove their backing objects from `BlobStore`.
pub async fn sweep_staged(
    db: &impl tokio_postgres::GenericClient,
    store: Arc<dyn BlobStore>,
    max_age: Duration,
) -> Result<usize, Error> {
    let secs = max_age.as_secs_f64();
    let rows = db
        .query(
            "DELETE FROM c1_staged_blobs
             WHERE created_at < now() - ($1::double precision * interval '1 second')
             RETURNING storage_key",
            &[&secs],
        )
        .await?;
    let keys: Vec<String> = rows.into_iter().map(|r| r.get(0)).collect();
    let count = keys.len();
    if !keys.is_empty() {
        tokio::task::spawn_blocking(move || {
            for key in keys {
                if let Err(e) = store.delete(&key) {
                    eprintln!("Failed to delete swept blob {key}: {e}");
                }
            }
        })
        .await
        .map_err(|e| -> Error { e.into() })?;
    }
    Ok(count)
}

/// Default local filesystem blob store keyed strictly by `private/{target_id}/{blob_id}`.
pub struct LocalBlobStore {
    root: PathBuf,
}

impl LocalBlobStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    pub fn default_dir() -> Self {
        let root = std::env::var_os("C1_BLOB_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("c1-blobs"));
        Self { root }
    }
    fn resolve(&self, key: &str) -> Result<PathBuf, Error> {
        let mut parts = key.split('/');
        let (Some("private"), Some(t), Some(b), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err("Invalid blob storage key".into());
        };
        let target: Uuid = t.parse().map_err(|_| "Invalid blob target key")?;
        let blob: Uuid = b.parse().map_err(|_| "Invalid blob id key")?;
        if t != target.to_string() || b != blob.to_string() {
            return Err("Non-canonical blob storage key".into());
        }
        Ok(self.root.join("private").join(t).join(b))
    }
}

impl BlobStore for LocalBlobStore {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), Error> {
        let path = self.resolve(key)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("tmp-{}", Uuid::new_v4()));
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), Error> {
        let path = self.resolve(key)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    fn download_url(&self, key: &str, filename: &str, mime: &str) -> Result<BlobDownload, Error> {
        let path = self.resolve(key)?;
        let data = std::fs::read(&path)?;
        Ok(BlobDownload::Bytes {
            mime: mime.to_owned(),
            filename: filename.to_owned(),
            data,
        })
    }
}

pub(super) fn storage_key(target: Uuid, blob_id: Uuid) -> String {
    format!("private/{target}/{blob_id}")
}

/// Build an RFC 6266 + RFC 5987 `Content-Disposition` header value with both an
/// ASCII-safe fallback `filename="..."` and UTF-8 `filename*=UTF-8''...`.
pub(super) fn content_disposition(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|&c| !c.is_control() && !matches!(c, '/' | '\\'))
        .collect();
    let base = if cleaned.trim().is_empty() {
        "download"
    } else {
        cleaned.as_str()
    };
    let ascii: String = base
        .chars()
        .map(|c| {
            if (c.is_ascii_graphic() && !matches!(c, '"' | ';')) || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ascii = if ascii.trim().is_empty() {
        "download"
    } else {
        ascii.as_str()
    };
    let mut encoded = String::with_capacity(base.len());
    for b in base.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                *b,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
        {
            encoded.push(*b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// Permit only HTTPS presigned URLs or loopback HTTP URLs (dev/test) with no control chars.
pub(super) fn safe_redirect_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://")
        || lower.starts_with("http://127.0.0.1:")
        || lower.starts_with("http://localhost:"))
        && !url.bytes().any(|b| b.is_ascii_control())
        && axum::http::HeaderValue::from_str(url).is_ok()
}

/// Pure FIPS 180-4 SHA-256 hex digest (zero extra crate dependencies).
pub(super) fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let pad = (56usize.wrapping_sub((data.len() + 1) % 64)) % 64;
    let mut msg = Vec::with_capacity(data.len() + 1 + pad + 8);
    msg.extend_from_slice(data);
    msg.push(0x80);
    msg.resize(msg.len() + pad, 0);
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(out, "{word:08x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn local_blob_store_rejects_traversal_keys() {
        let store = LocalBlobStore::new(std::env::temp_dir().join("c1-blob-unit"));
        let good = storage_key(Uuid::from_u128(1), Uuid::from_u128(2));
        assert!(store.resolve(&good).is_ok());
        for bad in [
            "../etc/passwd",
            "private/../etc/passwd",
            "public/00000000-0000-0000-0000-000000000001/00000000-0000-0000-0000-000000000002",
            "private/00000000-0000-0000-0000-000000000001/00000000-0000-0000-0000-000000000002/extra",
            "private/not-a-uuid/00000000-0000-0000-0000-000000000002",
        ] {
            assert!(store.resolve(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn content_disposition_and_redirect_url_hardening() {
        assert_eq!(
            content_disposition("Tim\u{2019}s Farm.pdf"),
            "attachment; filename=\"Tim_s Farm.pdf\"; filename*=UTF-8''Tim%E2%80%99s%20Farm.pdf"
        );
        assert_eq!(
            content_disposition("bad\"\r\n;name.pdf"),
            "attachment; filename=\"bad__name.pdf\"; filename*=UTF-8''bad%22%3Bname.pdf"
        );
        assert!(safe_redirect_url("https://s3.example.test/obj?sig=1"));
        assert!(safe_redirect_url("http://127.0.0.1:9000/bucket/obj"));
        assert!(safe_redirect_url("http://localhost:9000/bucket/obj"));
        assert!(!safe_redirect_url("javascript:alert(1)"));
        assert!(!safe_redirect_url("file:///etc/passwd"));
        assert!(!safe_redirect_url("http://evil.example/obj"));
        assert!(!safe_redirect_url(
            "https://s3.example.test/\r\nInjected: 1"
        ));
    }
}

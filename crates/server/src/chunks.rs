//! The durable store and its memory adapter hold immutable artifact chunks.
//! Only manifests committed by the queue can expose those chunks to a reader.
use anyhow::{Context, Result};
use axum::body::{Body, Bytes};
use brokkr_engine::artifacts::Chunk;
use sqlx::PgPool;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub enum Chunks {
    S3(reqwest::Client, Arc<crate::s3::Connection>),
    Postgres(PgPool),
    Memory(Arc<Mutex<BTreeMap<(String, String), Bytes>>>),
}
impl Chunks {
    pub fn open(db: Option<PgPool>) -> Self {
        db.map_or_else(|| Self::Memory(Arc::default()), Self::Postgres)
    }
    pub async fn put(&self, org: &str, bytes: Bytes) -> Result<Chunk> {
        let sha = brando_crypto::sha256_hex(&bytes);
        let part = Chunk {
            sha: sha.clone(),
            bytes: bytes.len() as u64,
        };
        match self {
            Self::S3(client, conn) => conn.put(client, org, &part, bytes).await?,
            Self::Memory(store) => {
                store
                    .lock()
                    .map_err(|_| anyhow::anyhow!("chunk store unavailable"))?
                    .entry((org.into(), sha))
                    .or_insert(bytes);
            }
            Self::Postgres(db) => {
                sqlx::query("INSERT INTO brokkr_artifact_chunks(org,sha,content) VALUES($1,$2,$3) ON CONFLICT(org,sha) DO NOTHING")
                    .bind(org).bind(sha).bind(bytes.as_ref()).execute(db).await?;
            }
        }
        Ok(part)
    }
    pub async fn json<T: serde::de::DeserializeOwned>(&self, org: &str, part: &Chunk) -> Result<T> {
        let bytes = self.get(org, part).await?;
        anyhow::ensure!(
            bytes.len() as u64 == part.bytes && brando_crypto::sha256_hex(&bytes) == part.sha,
            "job payload digest mismatch"
        );
        Ok(serde_json::from_slice(&bytes)?)
    }
    async fn get(&self, org: &str, part: &Chunk) -> Result<Bytes> {
        let sha = part.sha.as_str();
        match self {
            Self::S3(client, conn) => conn.get(client, org, part).await,
            Self::Memory(store) => store
                .lock()
                .map_err(|_| anyhow::anyhow!("chunk store unavailable"))?
                .get(&(org.into(), sha.into()))
                .cloned()
                .context("missing artifact chunk"),
            Self::Postgres(db) => Ok(sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT content FROM brokkr_artifact_chunks WHERE org=$1 AND sha=$2",
            )
            .bind(org)
            .bind(sha)
            .fetch_one(db)
            .await?
            .into()),
        }
    }
    pub async fn digest(&self, org: &str, parts: &[Chunk]) -> Result<String> {
        let mut digest = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
        for part in parts {
            digest.update(&self.get(org, part).await?);
        }
        Ok(hex::encode(digest.finish().as_ref()))
    }
    pub fn body_range(&self, org: String, parts: Vec<Chunk>, range: std::ops::Range<u64>) -> Body {
        let mut offset = 0;
        let slices = parts.into_iter().filter_map(move |part| {
            let start = offset;
            offset += part.bytes;
            let from = start.max(range.start);
            let to = offset.min(range.end);
            (from < to).then(|| (part, (from - start) as usize..(to - start) as usize))
        });
        let store = self.clone();
        Body::from_stream(futures_util::stream::try_unfold(
            (slices, store, org),
            |(mut slices, store, org)| async move {
                let Some((part, range)) = slices.next() else {
                    return Ok::<_, anyhow::Error>(None);
                };
                let bytes = store.get(&org, &part).await?;
                anyhow::ensure!(
                    bytes.len() as u64 == part.bytes,
                    "stored chunk length mismatch"
                );
                Ok(Some((bytes.slice(range), (slices, store, org))))
            },
        ))
    }
}

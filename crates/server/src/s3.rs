//! Path-style S3 requests for immutable artifact chunks. The signing key is
//! used only in the broker; the stock runner speaks its usual blob protocol.
use anyhow::{Context, Result, ensure};
use aws_credential_types::Credentials;
use aws_sigv4::{
    http_request::{
        PayloadChecksumKind, PercentEncodingMode, SignableBody, SignableRequest, SigningSettings,
        UriPathNormalizationMode, sign,
    },
    sign::v4,
};
use axum::body::Bytes;
use brokkr_engine::artifacts::Chunk;
use reqwest::{Client, Method, Request};
use serde::{Deserialize, Serialize};
use std::time::SystemTime;
use url::Url;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub endpoint: Url,
    pub bucket: String,
    pub region: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}
impl Connection {
    pub fn validate(&self) -> Result<()> {
        let endpoint = &self.endpoint;
        ensure!(
            matches!(endpoint.scheme(), "http" | "https")
                && endpoint.host_str().is_some()
                && endpoint.path() == "/"
                && endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.query().is_none()
                && endpoint.fragment().is_none(),
            "invalid S3 endpoint"
        );
        ensure!(
            (3..=63).contains(&self.bucket.len())
                && self.bucket.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b == b'.'
                    || b == b'-')
                && self.bucket.starts_with(|c: char| c.is_ascii_alphanumeric())
                && self.bucket.ends_with(|c: char| c.is_ascii_alphanumeric())
                && !self.bucket.contains(".."),
            "invalid bucket"
        );
        ensure!(
            !self.region.is_empty()
                && self
                    .region
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !self.access_key_id.is_empty()
                && !self.secret_access_key.is_empty(),
            "missing region or S3 credentials"
        );
        Ok(())
    }
    pub fn id(&self) -> String {
        brando_crypto::sha256_hex(format!("{}{}", self.endpoint, self.bucket).as_bytes())
    }
    fn request(&self, method: Method, org: &str, part: &Chunk, now: SystemTime) -> Result<Request> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid S3 URL"))?
            .clear()
            .extend([self.bucket.as_str(), org, "chunks", &part.sha]);
        let identity = Credentials::new(
            &self.access_key_id,
            &self.secret_access_key,
            self.session_token.clone(),
            None,
            "brokkr",
        )
        .into();
        let mut settings = SigningSettings::default();
        settings.percent_encoding_mode = PercentEncodingMode::Single;
        settings.uri_path_normalization_mode = UriPathNormalizationMode::Disabled;
        settings.payload_checksum_kind = PayloadChecksumKind::XAmzSha256;
        let params = v4::SigningParams::builder()
            .identity(&identity)
            .region(&self.region)
            .name("s3")
            .time(now)
            .settings(settings)
            .build()?
            .into();
        let body = if method == Method::PUT {
            SignableBody::Precomputed(part.sha.clone())
        } else {
            SignableBody::Bytes(&[])
        };
        let signable =
            SignableRequest::new(method.as_str(), url.as_str(), std::iter::empty(), body)?;
        let (instructions, _) = sign(signable, &params)?.into_parts();
        let mut request = Request::new(method, url);
        for (name, value) in instructions.headers() {
            let mut header = reqwest::header::HeaderValue::from_str(value)?;
            header.set_sensitive(matches!(name, "authorization" | "x-amz-security-token"));
            request.headers_mut().insert(
                reqwest::header::HeaderName::from_bytes(name.as_bytes())?,
                header,
            );
        }
        Ok(request)
    }
    pub async fn put(&self, client: &Client, org: &str, part: &Chunk, bytes: Bytes) -> Result<()> {
        let mut request = self.request(Method::PUT, org, part, SystemTime::now())?;
        *request.body_mut() = Some(bytes.into());
        let response = client.execute(request).await?;
        ensure!(
            response.status().is_success(),
            "S3 chunk PUT returned {}",
            response.status()
        );
        Ok(())
    }
    pub async fn get(&self, client: &Client, org: &str, part: &Chunk) -> Result<Bytes> {
        let request = self.request(Method::GET, org, part, SystemTime::now())?;
        let mut response = client.execute(request).await?;
        ensure!(
            response.status().is_success(),
            "S3 chunk GET returned {}",
            response.status()
        );
        let size = usize::try_from(part.bytes).context("invalid chunk size")?;
        ensure!(
            response.content_length().is_none_or(|n| n == part.bytes),
            "S3 chunk size mismatch"
        );
        let mut bytes = Vec::with_capacity(size);
        while let Some(chunk) = response.chunk().await? {
            ensure!(chunk.len() <= size - bytes.len(), "oversized S3 chunk");
            bytes.extend_from_slice(&chunk);
        }
        ensure!(
            bytes.len() == size && brando_crypto::sha256_hex(&bytes) == part.sha,
            "S3 chunk integrity check failed"
        );
        Ok(bytes.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aws_signs_the_payload_and_the_tenant_qualified_object_path() {
        let conn = Connection {
            endpoint: "https://storage.example.test:9000".parse().unwrap(),
            bucket: "brokkr-ci".into(),
            region: "us-east-1".into(),
            access_key_id: "example".into(),
            secret_access_key: "secret".into(),
            session_token: None,
        };
        let now =
            SystemTime::from(chrono::DateTime::parse_from_rfc3339("2024-01-02T03:04:05Z").unwrap());
        let part = Chunk {
            sha: brando_crypto::sha256_hex(b"hello"),
            bytes: 5,
        };
        // Independently computed HMAC-SHA256 SigV4 vectors for this endpoint and object.
        for (method, signature) in [
            (
                Method::PUT,
                "36e3d0c6a8a61e4e082781f8f0ebe8830a3576d8211f9d24150a22bc79871041",
            ),
            (
                Method::GET,
                "c1f72ee4a81c0ee98b219d5ed25bc83c6e9458c413a53de53c55f78b8825bd2e",
            ),
        ] {
            let request = conn.request(method, "octo", &part, now).unwrap();
            assert_eq!(
                request.url().path(),
                format!("/brokkr-ci/octo/chunks/{}", part.sha)
            );
            assert!(
                request.headers()["authorization"]
                    .to_str()
                    .unwrap()
                    .ends_with(signature)
            );
        }
    }
}

//! First-party action archives for workflows using Hackman's native services.
use crate::api::{Result, missing};
use axum::{
    Router,
    extract::Path,
    http::header,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use std::sync::LazyLock;

pub(crate) struct Bundle {
    name: &'static str,
    tar: &'static [u8],
    zip: &'static [u8],
    revision: String,
}

impl Bundle {
    fn new(name: &'static str, tar: &'static [u8], zip: &'static [u8]) -> Self {
        Self {
            name,
            tar,
            zip,
            revision: brando_crypto::sha256_hex(tar),
        }
    }

    pub(crate) fn revision(&self) -> &str {
        &self.revision
    }

    pub(crate) fn info(&self, origin: &str, name: &str, rev: &str) -> Value {
        let base = format!("{origin}/_brokkr/actions/{}/{}", self.revision, self.name);
        json!({"nameWithOwner":name,"resolvedNameWithOwner":format!("brokkr/{}",self.name),
            "ref":rev,"resolvedSha":self.revision,"tarballUrl":format!("{base}.tar.gz"),
            "zipballUrl":format!("{base}.zip")})
    }
}

macro_rules! bundle {
    ($name:literal) => {
        Bundle::new(
            $name,
            include_bytes!(concat!("../assets/actions/", $name, ".tar.gz")),
            include_bytes!(concat!("../assets/actions/", $name, ".zip")),
        )
    };
}

static BUNDLES: LazyLock<[Bundle; 3]> = LazyLock::new(|| {
    [
        bundle!("attest"),
        bundle!("upload-artifact"),
        bundle!("download-artifact"),
    ]
});

pub(crate) fn candidate(name: &str, rev: &str) -> Option<&'static Bundle> {
    match (name.to_ascii_lowercase().as_str(), rev) {
        ("actions/attest-build-provenance", "v1") => Some(&BUNDLES[0]),
        ("actions/upload-artifact", "v4") => Some(&BUNDLES[1]),
        ("actions/download-artifact", "v4") => Some(&BUNDLES[2]),
        _ => None,
    }
}

pub(crate) fn needs_artifact_compatibility(event: &Value) -> bool {
    let Some(origin) = event["server_url"].as_str() else {
        return false;
    };
    let url = url::Url::parse(origin).ok();
    !url.as_ref()
        .and_then(url::Url::host_str)
        .is_some_and(|host| {
            host == "github.com" || host.ends_with(".ghe.com") || host.ends_with(".localhost")
        })
}

pub(crate) fn router() -> Router<crate::api::App> {
    Router::new().route("/_brokkr/actions/{revision}/{file}", get(archive))
}

async fn archive(Path((revision, file)): Path<(String, String)>) -> Result<Response> {
    let bundle = BUNDLES
        .iter()
        .find(|b| b.revision == revision)
        .ok_or_else(missing)?;
    let (bytes, mime) = if file.strip_suffix(".tar.gz") == Some(bundle.name) {
        (bundle.tar, "application/gzip")
    } else if file.strip_suffix(".zip") == Some(bundle.name) {
        (bundle.zip, "application/zip")
    } else {
        return Err(missing());
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        bytes,
    )
        .into_response())
}

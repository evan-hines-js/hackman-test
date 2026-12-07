//! Workload identity is authorized against the active job on each exchange.
use crate::api::{App, Result, bad, missing, unauthorized, unavailable};
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair},
};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::HeaderMap,
    routing::get,
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use brokkr_engine::queue::JobHeader;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

pub struct Issuer {
    key: RsaKeyPair,
    public: Value,
    kid: String,
}
impl Issuer {
    pub fn open(path: &PathBuf) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path)?;
        let key = RsaKeyPair::from_pkcs8(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid OIDC PKCS#8 DER key"))?;
        Ok(Self::new(key))
    }
    pub fn new(key: RsaKeyPair) -> Self {
        let public = key.public_key();
        let kid = B64.encode(brando_crypto::sha256(public.as_ref()));
        let public = json!({"kty":"RSA","alg":"RS256","use":"sig","kid":kid,
            "n": B64.encode(public.modulus().big_endian_without_leading_zero()),
            "e": B64.encode(public.exponent().big_endian_without_leading_zero())});
        Self { key, public, kid }
    }
    fn sign(&self, claims: Value) -> anyhow::Result<String> {
        let header = json!({"alg":"RS256","typ":"JWT","kid":self.kid});
        let signed = format!(
            "{}.{}",
            B64.encode(serde_json::to_vec(&header)?),
            B64.encode(serde_json::to_vec(&claims)?)
        );
        Ok(format!(
            "{signed}.{}",
            B64.encode(self.signature(signed.as_bytes())?)
        ))
    }
    pub(crate) fn dsse(&self, statement: &Value) -> anyhow::Result<Value> {
        let kind = "application/vnd.in-toto+json";
        let payload = serde_json::to_vec(statement)?;
        let mut pae = format!("DSSEv1 {} {kind} {} ", kind.len(), payload.len()).into_bytes();
        pae.extend_from_slice(&payload);
        let signature = STANDARD.encode(self.signature(&pae)?);
        Ok(
            json!({"payloadType":kind,"payload":STANDARD.encode(payload),"signatures":[{"keyid":self.kid,"sig":signature}]}),
        )
    }
    fn signature(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        let mut sig = vec![0; self.key.public_key().modulus_len()];
        self.key
            .sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), input, &mut sig)
            .map_err(|_| anyhow::anyhow!("workload signing failed"))?;
        Ok(sig)
    }
}
pub fn router() -> Router<App> {
    Router::new()
        .route("/oidc/token", get(token))
        .route("/oidc/jwks", get(jwks))
        .route("/.well-known/openid-configuration", get(discovery))
}
async fn jwks(State(s): State<App>) -> Result<Json<Value>> {
    let issuer = s.oidc.as_ref().ok_or_else(missing)?;
    Ok(Json(json!({"keys":[issuer.public]})))
}
async fn discovery(State(s): State<App>) -> Result<Json<Value>> {
    s.oidc.as_ref().ok_or_else(missing)?;
    let origin = s.config.origin();
    Ok(Json(
        json!({"issuer":origin, "jwks_uri":format!("{origin}/oidc/jwks"),
        "subject_types_supported":["public"],"response_types_supported":["id_token"],
        "id_token_signing_alg_values_supported":["RS256"],"scopes_supported":["openid"]}),
    ))
}
#[derive(Deserialize)]
struct Audience {
    audience: Option<String>,
}
async fn token(
    State(s): State<App>,
    h: HeaderMap,
    Query(query): Query<Audience>,
) -> Result<Json<Value>> {
    let signer = s.oidc.as_ref().ok_or_else(missing)?;
    let now = s.now();
    let (org, id, run) = s.active_job(&h).await?;
    let spec: JobHeader = run.jobs[id.index].spec.read().map_err(unavailable)?;
    if !spec.id_token {
        return Err(unauthorized());
    }
    let event = run.event.tree().map_err(unavailable)?;
    let repo = event["repo"]
        .as_str()
        .ok_or_else(|| bad("missing repository"))?;
    let reference = event["ref"].as_str().unwrap_or("refs/heads/main");
    if repo.contains(':') || reference.is_empty() || reference.contains(':') {
        return Err(bad("invalid workload subject"));
    }
    let aud = query.audience.as_deref().unwrap_or(s.config.origin());
    let environment = run.jobs[id.index]
        .environment
        .as_ref()
        .map(|e| &e.target.name);
    let subject = match environment {
        Some(name) => format!("repo:{repo}:environment:{}", name.replace(':', "%3A")),
        None => format!("repo:{repo}:ref:{reference}"),
    };
    let mut claims = json!({"iss":s.config.origin(),"sub":subject,
        "aud":aud,"iat":now,"nbf":now,"exp":now+300,"jti":Uuid::new_v4().to_string(),
        "repository":repo,"repository_owner":org,"ref":reference,"sha":event["sha"],
        "workflow":run.name,"job":spec.key,"run_id":id.run,"actor":event["actor"],
        "event_name":event["name"],"runner_environment":"self-hosted"});
    if let Some(name) = environment {
        claims["environment"] = json!(name);
    }
    let jwt = signer.sign(claims).map_err(unavailable)?;
    Ok(Json(json!({"value":jwt})))
}

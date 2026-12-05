//! Browser sign-in through the configured realm. Only an issuer-bound, immutable
//! subject can receive the organization roles assigned in server configuration.
use crate::{
    access,
    api::{Api, App, Error, Result, missing, unauthorized, unavailable},
    auth,
    config::Keycloak,
    login,
};
use axum::{
    Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use brokkr_engine::accounts::Role;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const SESSION: &str = "brokkr_keycloak";
const ATTEMPT: &str = "brokkr_kc_attempt";
const LABEL: &str = "brokkr.keycloak.oauth.v1";

pub fn router() -> Router<App> {
    Router::new()
        .route("/auth/keycloak", get(start))
        .route("/auth/keycloak/callback", get(callback))
}
fn endpoint(kc: &Keycloak, path: &str) -> String {
    format!(
        "{}/protocol/openid-connect/{path}",
        kc.issuer.as_str().trim_end_matches('/')
    )
}
pub(crate) fn identity<'a>(
    s: &'a Api,
    h: &HeaderMap,
) -> Option<(String, &'a BTreeMap<String, Role>)> {
    if h.contains_key("authorization") {
        return None;
    }
    let kc = s.config.keycloak.as_ref()?;
    let claims = auth::verify(&s.key, access::cookie(h, SESSION)?, "keycloak-ui", s.now()).ok()?;
    if claims["iss"].as_str()? != kc.issuer.as_str() {
        return None;
    }
    Some((
        claims["name"].as_str()?.into(),
        kc.subjects.get(claims["sub"].as_str()?)?,
    ))
}
async fn start(State(s): State<App>, headers: HeaderMap) -> Result<Response> {
    let kc = s.config.keycloak.as_ref().ok_or_else(missing)?;
    if let Some(host) = headers.get(axum::http::header::HOST)
        && host.as_bytes() != s.config.public_url.authority().as_bytes()
    {
        return Ok(Redirect::to(&format!("{}/auth/keycloak", s.config.origin())).into_response());
    }
    let (a, sealed, challenge) = login::challenge(&s, LABEL)?;
    let mut url = url::Url::parse(&endpoint(kc, "auth")).map_err(unavailable)?;
    let redirect = format!("{}/auth/keycloak/callback", s.config.origin());
    url.query_pairs_mut().extend_pairs([
        ("client_id", kc.client_id.as_str()),
        ("response_type", "code"),
        ("redirect_uri", &redirect),
        ("scope", "openid profile"),
        ("state", &a.nonce),
        ("nonce", &a.nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    let mut r = Redirect::to(url.as_str()).into_response();
    login::set_cookie(&s, &mut r, ATTEMPT, &B64.encode(sealed), 600)?;
    Ok(r)
}
#[derive(Deserialize)]
struct Code {
    code: String,
    state: String,
}
#[derive(Deserialize)]
struct Exchange {
    id_token: String,
}
fn decode(part: &str) -> Option<Value> {
    serde_json::from_slice(&B64.decode(part).ok()?).ok()
}
fn verify(token: &str, keys: &Value, kc: &Keycloak, nonce: &str, now: i64) -> Option<Value> {
    let (signed, sig) = token.rsplit_once('.')?;
    let (header, body) = signed.split_once('.')?;
    let h = decode(header)?;
    if h["alg"] != "RS256" {
        return None;
    }
    let kid = h["kid"].as_str()?;
    let k = keys["keys"]
        .as_array()?
        .iter()
        .find(|k| k["kid"] == kid && k["kty"] == "RSA" && k["use"] == "sig")?;
    aws_lc_rs::signature::RsaPublicKeyComponents {
        n: B64.decode(k["n"].as_str()?).ok()?,
        e: B64.decode(k["e"].as_str()?).ok()?,
    }
    .verify(
        &aws_lc_rs::signature::RSA_PKCS1_2048_8192_SHA256,
        signed.as_bytes(),
        &B64.decode(sig).ok()?,
    )
    .ok()?;
    let c = decode(body)?;
    let audience = c["aud"] == kc.client_id
        || c["aud"]
            .as_array()
            .is_some_and(|v| v.iter().any(|a| a == &kc.client_id));
    (audience
        && c["azp"] == kc.client_id
        && c["iss"] == kc.issuer.as_str()
        && c["nonce"] == nonce
        && c["exp"].as_i64()? > now
        && c["iat"].as_i64()? <= now + 30
        && c["nbf"].as_i64().is_none_or(|n| n <= now + 30))
    .then_some(c)
}
async fn callback(State(s): State<App>, h: HeaderMap, Query(c): Query<Code>) -> Result<Response> {
    let kc = s.config.keycloak.as_ref().ok_or_else(missing)?;
    let a = login::attempt(&s, &h, &c.state, ATTEMPT, LABEL)?;
    let redirect = format!("{}/auth/keycloak/callback", s.config.origin());
    let token: Exchange = s
        .http
        .post(endpoint(kc, "token"))
        .basic_auth(&kc.client_id, Some(&kc.client_secret))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", &c.code),
            ("redirect_uri", &redirect),
            ("code_verifier", &a.verifier),
        ])
        .send()
        .await
        .map_err(unavailable)?
        .error_for_status()
        .map_err(|_| unauthorized())?
        .json()
        .await
        .map_err(unavailable)?;
    let keys: Value = s
        .http
        .get(endpoint(kc, "certs"))
        .send()
        .await
        .map_err(unavailable)?
        .error_for_status()
        .map_err(unavailable)?
        .json()
        .await
        .map_err(unavailable)?;
    let claims = verify(&token.id_token, &keys, kc, &a.nonce, s.now()).ok_or_else(unauthorized)?;
    let sub = claims["sub"].as_str().ok_or_else(unauthorized)?;
    if !kc.subjects.contains_key(sub) {
        return Err(Error(
            StatusCode::FORBIDDEN,
            "Your Keycloak account has no Hackman organization assigned.".into(),
        ));
    }
    let name = claims["preferred_username"].as_str().unwrap_or(sub);
    let ttl = (claims["exp"].as_i64().ok_or_else(unauthorized)? - s.now()).clamp(0, 3600);
    let session = auth::mint(
        &s.key,
        "keycloak-ui",
        "",
        s.now(),
        ttl,
        json!({"iss":kc.issuer.as_str(),"sub":sub,"name":name}),
    )
    .map_err(unavailable)?;
    let mut r = Redirect::to("/search").into_response();
    login::set_cookie(&s, &mut r, ATTEMPT, "", 0)?;
    login::set_cookie(&s, &mut r, SESSION, &session, ttl)?;
    Ok(r)
}

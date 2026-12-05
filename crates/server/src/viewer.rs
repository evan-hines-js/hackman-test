//! A short-lived, tenant-scoped viewer session for the loopback lab dashboard.
use crate::{
    access,
    api::{Api, App, Result, bearer, unauthorized, unavailable},
    auth,
    config::Config,
    login::set_cookie,
    ui::asset,
};
use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

const AUD: &str = "loopback-view";
const COOKIE: &str = "brokkr_view";

pub fn token(cfg: &Config, org: &str, port: u16, now: i64) -> anyhow::Result<String> {
    anyhow::ensure!(
        port != 0 && cfg.organizations.contains_key(org),
        "expected a local port and configured organization"
    );
    auth::mint(
        &cfg.validate()?,
        AUD,
        org,
        now,
        1800,
        json!({"origin":format!("http://127.0.0.1:{port}")}),
    )
}
pub fn router() -> Router<App> {
    Router::new()
        .route(
            "/view",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../assets/view.html"),
                )
            }),
        )
        .route(
            "/assets/view.js",
            get(|| async { asset("text/javascript", include_str!("../assets/view.js")) }),
        )
        .route("/auth/view", post(exchange))
}
fn claims(s: &Api, h: &HeaderMap, value: &str) -> Result<Value> {
    let claims = auth::verify(&s.key, value, AUD, s.now()).map_err(|_| unauthorized())?;
    let host = h
        .get("host")
        .and_then(|h| h.to_str().ok())
        .ok_or_else(unauthorized)?;
    if claims["origin"]
        .as_str()
        .and_then(|o| o.strip_prefix("http://"))
        != Some(host)
        || !claims["org"]
            .as_str()
            .is_some_and(|org| s.config.organizations.contains_key(org))
    {
        return Err(unauthorized());
    }
    Ok(claims)
}
pub(crate) fn tenant(s: &Api, h: &HeaderMap) -> Option<String> {
    if h.contains_key("authorization") || access::cookie(h, "brokkr_session").is_some() {
        return None;
    }
    claims(s, h, access::cookie(h, COOKIE)?).ok()?["org"]
        .as_str()
        .map(str::to_owned)
}
async fn exchange(State(s): State<App>, h: HeaderMap) -> Result<Response> {
    let token = bearer(&h, "Bearer ")?;
    let data = claims(&s, &h, token)?;
    if h.get("origin").and_then(|v| v.to_str().ok()) != data["origin"].as_str() {
        return Err(unauthorized());
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    set_cookie(
        &s,
        &mut response,
        COOKIE,
        token,
        data["exp"]
            .as_i64()
            .ok_or_else(|| unavailable("invalid viewer expiration"))?
            - s.now(),
    )?;
    Ok(response)
}
pub(crate) fn logout(s: &Api, h: &HeaderMap) -> Result<Option<Response>> {
    if tenant(s, h).is_none() {
        return Ok(None);
    }
    let origin = h
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("http://"));
    if origin.is_none() || origin != h.get("host").and_then(|v| v.to_str().ok()) {
        return Err(unauthorized());
    }
    let mut response = axum::response::Redirect::to("/sign-in").into_response();
    set_cookie(s, &mut response, COOKIE, "", 0)?;
    Ok(Some(response))
}

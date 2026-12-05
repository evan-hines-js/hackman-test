//! GitHub authorization-code sign-in. The browser challenge and PKCE verifier
//! are bound in a short-lived sealed cookie. Only token hashes enter Brando.
use crate::{
    access,
    api::{Api, App, Result, bad, missing, unauthorized, unavailable},
};
use axum::{
    Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use brokkr_engine::accounts::{Account, CredentialKind, Group, Role, Update};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const LABEL: &str = "brokkr.github.oauth.v1";
const ATTEMPT: &str = "brokkr_oauth";
const SESSION: &str = "brokkr_session";
const SESSION_SECONDS: i64 = 8 * 60 * 60;
pub fn router() -> Router<App> {
    Router::new()
        .merge(crate::keycloak::router())
        .route("/auth/github", get(start))
        .route("/auth/github/callback", get(callback))
        .route("/sign-out", post(logout))
}
pub(crate) fn set_cookie(
    s: &Api,
    r: &mut Response,
    name: &str,
    val: &str,
    secs: i64,
) -> Result<()> {
    let secure = if s.config.public_url.scheme() == "https" {
        "; Secure"
    } else {
        ""
    };
    let v = format!("{name}={val}; Path=/; HttpOnly; SameSite=Lax; Max-Age={secs}{secure}");
    r.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&v).map_err(unavailable)?,
    );
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(())
}
#[derive(Deserialize, Serialize)]
pub(crate) struct Attempt {
    pub nonce: String,
    pub verifier: String,
    expires: i64,
}
pub(crate) fn challenge(s: &Api, label: &str) -> Result<(Attempt, Vec<u8>, String)> {
    let a = Attempt {
        nonce: access::value(""),
        verifier: access::value(""),
        expires: s.now() + 600,
    };
    let bytes = serde_json::to_vec(&a).map_err(unavailable)?;
    let encrypted = brando_crypto::seal::seal(
        &s.key,
        label,
        brando_crypto::random_bytes(),
        s.config.origin().as_bytes(),
        &bytes,
    )
    .map_err(unavailable)?;
    let challenge = B64.encode(brando_crypto::sha256(a.verifier.as_bytes()));
    Ok((a, encrypted, challenge))
}
async fn start(State(s): State<App>) -> Result<Response> {
    let cfg = s.config.github.as_ref().ok_or_else(missing)?;
    let (a, encrypted, challenge) = challenge(&s, LABEL)?;
    let callback = format!("{}/auth/github/callback", s.config.origin());
    let mut url =
        url::Url::parse("https://github.com/login/oauth/authorize").map_err(unavailable)?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", cfg.client_id.as_str()),
        ("redirect_uri", &callback),
        ("scope", "read:org user:email"),
        ("state", &a.nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    let mut r = Redirect::to(url.as_str()).into_response();
    set_cookie(&s, &mut r, ATTEMPT, &B64.encode(encrypted), 600)?;
    Ok(r)
}
#[derive(Deserialize)]
struct Code {
    code: String,
    state: String,
}
pub(crate) fn attempt(
    s: &Api,
    h: &HeaderMap,
    state: &str,
    name: &str,
    label: &str,
) -> Result<Attempt> {
    let raw = access::cookie(h, name).ok_or_else(unauthorized)?;
    let sealed = B64.decode(raw).map_err(|_| unauthorized())?;
    let bytes = brando_crypto::seal::open(&s.key, label, s.config.origin().as_bytes(), &sealed)
        .ok_or_else(unauthorized)?;
    let a: Attempt = serde_json::from_slice(&bytes).map_err(|_| unauthorized())?;
    if a.expires <= s.now()
        || !brando_crypto::constant_time_eq(a.nonce.as_bytes(), state.as_bytes())
    {
        return Err(unauthorized());
    }
    Ok(a)
}
#[derive(Deserialize)]
struct Exchange {
    access_token: String,
}
#[derive(Deserialize)]
struct Identity {
    id: u64,
    login: String,
    email: Option<String>,
}
#[derive(Deserialize)]
struct Email {
    email: String,
    verified: bool,
    primary: bool,
}
async fn provider<T: serde::de::DeserializeOwned>(s: &Api, token: &str, path: &str) -> Result<T> {
    let r = s
        .http
        .get(format!("https://api.github.com{path}"))
        .header("accept", "application/vnd.github+json")
        .bearer_auth(token)
        .send()
        .await
        .map_err(unavailable)?;
    if !r.status().is_success() {
        return Err(unavailable(format!(
            "GitHub identity API returned {}",
            r.status()
        )));
    }
    r.json().await.map_err(unavailable)
}
fn group(
    s: &Api,
    groups: &mut BTreeMap<String, Group>,
    identity: &Identity,
    role: Role,
) -> Result<()> {
    let slug = identity.login.to_ascii_lowercase();
    if slug.is_empty() || !slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(bad("invalid GitHub namespace"));
    }
    if s.config
        .organizations
        .get(&slug)
        .is_none_or(|cfg| cfg.github_id == Some(identity.id))
    {
        groups.insert(
            slug,
            Group {
                provider: identity.id,
                role,
            },
        );
    }
    Ok(())
}
async fn account(s: &Api, token: &str) -> Result<Account> {
    let user: Identity = provider(s, token, "/user").await?;
    let mut groups = BTreeMap::new();
    group(s, &mut groups, &user, Role::Owner)?;
    for page in 1..=11 {
        let batch: Vec<Identity> =
            provider(s, token, &format!("/user/orgs?per_page=100&page={page}")).await?;
        for org in &batch {
            group(s, &mut groups, org, Role::Member)?;
        }
        if batch.len() < 100 {
            break;
        }
        if page == 11 {
            return Err(bad("organization limit exceeded"));
        }
    }
    let email = if user.email.is_some() {
        user.email
    } else {
        let emails: Vec<Email> = provider(s, token, "/user/emails").await?;
        emails
            .into_iter()
            .find(|e| e.verified && e.primary)
            .map(|e| e.email)
    };
    Ok(Account {
        id: user.id,
        login: user.login,
        email,
        groups,
    })
}
async fn callback(State(s): State<App>, h: HeaderMap, Query(c): Query<Code>) -> Result<Response> {
    let cfg = s.config.github.as_ref().ok_or_else(missing)?;
    let a = attempt(&s, &h, &c.state, ATTEMPT, LABEL)?;
    let redirect = format!("{}/auth/github/callback", s.config.origin());
    let credentials = [
        ("client_id", &cfg.client_id),
        ("client_secret", &cfg.client_secret),
        ("code", &c.code),
        ("redirect_uri", &redirect),
        ("code_verifier", &a.verifier),
    ];
    let r = s
        .http
        .post("https://github.com/login/oauth/access_token")
        .header("accept", "application/json")
        .form(&credentials)
        .send()
        .await
        .map_err(unavailable)?
        .error_for_status()
        .map_err(unavailable)?;
    let token: Exchange = r.json().await.map_err(|_| unauthorized())?;
    let account = account(&s, &token.access_token).await?;
    let session = access::value("bk_session_");
    access::update(
        &s,
        Update::SignedIn {
            account,
            digest: access::digest(&session),
            expires: (s.now() + SESSION_SECONDS) * 1000,
        },
    )
    .await?;
    let mut r = Redirect::to("/repositories").into_response();
    set_cookie(&s, &mut r, ATTEMPT, "", 0)?;
    set_cookie(&s, &mut r, SESSION, &session, SESSION_SECONDS)?;
    Ok(r)
}
async fn logout(State(s): State<App>, h: HeaderMap) -> Result<Response> {
    if crate::keycloak::identity(&s, &h).is_some() {
        access::browser_write(&s, &h)?;
        let mut response = Redirect::to("/sign-in").into_response();
        set_cookie(&s, &mut response, crate::keycloak::SESSION, "", 0)?;
        return Ok(response);
    }
    if let Some(response) = crate::viewer::logout(&s, &h)? {
        return Ok(response);
    }
    let (account, grant, digest) = access::human(&s, &h, true).await?;
    if grant.kind != CredentialKind::Browser {
        return Err(unauthorized());
    }
    access::update(
        &s,
        Update::Revoked {
            account: account.id,
            digest,
        },
    )
    .await?;
    let mut r = Redirect::to("/sign-in").into_response();
    set_cookie(&s, &mut r, SESSION, "", 0)?;
    Ok(r)
}

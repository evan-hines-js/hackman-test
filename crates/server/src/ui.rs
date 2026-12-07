//! Browser routes use the same session, tenant checks and read models as the API.
use crate::{
    access,
    api::{App, Result},
};
use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};

pub(crate) async fn browser_sign_in(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let navigation = request.method() == Method::GET
        && !headers.contains_key(header::AUTHORIZATION)
        && match headers.get("sec-fetch-mode") {
            Some(mode) => mode == "navigate",
            None => headers
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|accept| {
                    accept
                        .split(',')
                        .any(|item| item.split(';').next().unwrap_or("").trim() == "text/html")
                }),
        };
    let response = next.run(request).await;
    if navigation && response.status() == StatusCode::UNAUTHORIZED {
        let mut redirect = Redirect::to("/sign-in").into_response();
        redirect
            .headers_mut()
            .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
        redirect
    } else {
        response
    }
}
pub fn router() -> Router<App> {
    Router::new()
        .merge(crate::viewer::router())
        .route("/", get(workspace))
        .route("/agents", get(workspace))
        .route(
            "/assets/agents.js",
            get(|| async { asset("text/javascript", include_str!("../assets/agents.js")) }),
        )
        .route(
            "/assets/agents.css",
            get(|| async { asset("text/css", include_str!("../assets/agents.css")) }),
        )
        .route("/search", get(workspace))
        .route("/profiles", get(workspace))
        .route("/knowledge", get(workspace))
        .route(
            "/assets/search.js",
            get(|| async { asset("text/javascript", include_str!("../assets/search.js")) }),
        )
        .route("/reviews", get(workspace))
        .route(
            "/assets/reviews.js",
            get(|| async { asset("text/javascript", include_str!("../assets/reviews.js")) }),
        )
        .route("/repositories", get(workspace))
        .route("/runners", get(workspace))
        .route("/policies", get(workspace))
        .route(
            "/assets/js-yaml-4.3.2.mjs",
            get(|| async {
                asset(
                    "text/javascript",
                    include_str!("../assets/vendor/js-yaml-4.3.2/js-yaml.mjs"),
                )
            }),
        )
        .route(
            "/assets/policies.js",
            get(|| async { asset("text/javascript", include_str!("../assets/policies.js")) }),
        )
        .route("/runs", get(workspace))
        .route("/runs/{id}", get(workspace))
        .route("/switch/{org}", get(switch))
        .route("/sign-in", get(sign_in))
        .route(
            "/assets/operator.js",
            get(|| async { asset("text/javascript", include_str!("../assets/operator.js")) }),
        )
        .route(
            "/assets/brokkr.css",
            get(|| async { asset("text/css", include_str!("../assets/brokkr.css")) }),
        )
        .route(
            "/assets/brokkr.js",
            get(|| async { asset("text/javascript", include_str!("../assets/brokkr.js")) }),
        )
        .route("/api/orgs/{org}/runs/{id}/bpmn", get(process))
}
pub(crate) fn asset(kind: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, kind),
      (header::CACHE_CONTROL, "no-store"),
      (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
      (header::REFERRER_POLICY, "same-origin"),
      (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'")],body).into_response()
}
async fn sign_in(State(s): State<App>) -> Response {
    let html = if s.config.keycloak.is_some() {
        include_str!("../assets/keycloak.html")
    } else if s.config.github.is_some() {
        include_str!("../assets/sign-in.html")
    } else {
        include_str!("../assets/no-login.html")
    };
    asset("text/html; charset=utf-8", html)
}
async fn workspace(State(s): State<App>, h: HeaderMap) -> Result<Response> {
    if crate::keycloak::identity(&s, &h).is_none()
        && crate::viewer::tenant(&s, &h).is_none()
        && let Err(e) = access::human(&s, &h, false).await
    {
        return if e.0 == StatusCode::UNAUTHORIZED {
            Ok(Redirect::to("/sign-in").into_response())
        } else {
            Err(e)
        };
    }
    Ok(asset(
        "text/html; charset=utf-8",
        include_str!("../assets/workspace.html"),
    ))
}
async fn switch(State(s): State<App>, Path(org): Path<String>, h: HeaderMap) -> Result<Redirect> {
    s.authorize(&org, &h, access::Action::View, false).await?;
    Ok(Redirect::to(&format!("/agents?org={org}")))
}
async fn process(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<Response> {
    s.authorize(&org, &h, access::Action::View, false).await?;
    let run = s.read(&org, &id).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/xml"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"workflow.bpmn\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        run.xml,
    )
        .into_response())
}

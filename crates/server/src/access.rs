//! Authorization resolves the current role within the addressed organization
//! before evaluating its capability. Human credentials carry no cached roles.
use crate::api::{Api, App, Error, Result, bad, bearer, missing, unauthorized, unavailable};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get},
};
use brokkr_engine::{
    accounts::{Account, CredentialKind, DIRECTORY, Found, Grant, Lookup, Role, Update},
    queue::{Operation, Selection, View},
};
use cedar_policy::{
    Authorizer, Context, Decision, Entities, EntityId, EntityUid, PolicySet, Request,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::str::FromStr;
use uuid::Uuid;

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/account", get(me))
        .route("/api/account/keys", get(keys).post(issue))
        .route("/api/account/keys/{id}", delete(revoke))
}
#[derive(Clone, Copy)]
pub enum Action {
    View,
    Submit,
    Search,
    Cancel,
    Runners,
    Secrets,
    Variables,
    Connections,
    Policies,
    ReviewDeployment,
}
impl Action {
    fn id(self) -> &'static str {
        match self {
            Self::View => "view_runs",
            Self::Search => "search_claims",
            Self::Submit => "submit_inline",
            Self::Cancel => "cancel_runs",
            Self::Runners => "manage_runners",
            Self::Secrets => "manage_secrets",
            Self::Variables => "manage_variables",
            Self::Connections => "manage_connections",
            Self::ReviewDeployment => "review_deployment",
            Self::Policies => "manage_sandbox_policies",
        }
    }
}
pub struct Policy(PolicySet);
impl Policy {
    pub fn load() -> anyhow::Result<Self> {
        Ok(Self(PolicySet::from_str(include_str!("access.cedar"))?))
    }
    fn allows(&self, org: &str, role: Role, action: Action) -> Result<bool> {
        let uid = |ty: &str, id: &str| -> Result<EntityUid> {
            Ok(EntityUid::from_type_name_and_id(
                ty.parse().map_err(unavailable)?,
                EntityId::from_str(id).map_err(unavailable)?,
            ))
        };
        let req = Request::new(
            uid("Role", role.name())?,
            uid("Action", action.id())?,
            uid("Organization", org)?,
            Context::empty(),
            None,
        )
        .map_err(unavailable)?;
        Ok(Authorizer::new()
            .is_authorized(&req, &self.0, &Entities::empty())
            .decision()
            == Decision::Allow)
    }
}
pub(crate) fn cookie<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get_all("cookie")
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|s| s.split(';'))
        .find_map(|pair| {
            let (k, v) = pair.trim().split_once('=')?;
            (k == name).then_some(v)
        })
}
pub(crate) fn browser_write(s: &Api, h: &HeaderMap) -> Result<()> {
    if h.get("origin").and_then(|v| v.to_str().ok()) != Some(s.config.origin()) {
        return Err(Error(
            StatusCode::FORBIDDEN,
            "invalid request origin".into(),
        ));
    }
    Ok(())
}
pub(crate) fn value(prefix: &str) -> String {
    format!(
        "{prefix}{}",
        brando_core::text::hex(&brando_crypto::random_bytes::<32>())
    )
}
pub(crate) fn digest(v: &str) -> String {
    brando_crypto::sha256_hex(v.as_bytes())
}
pub async fn lookup(s: &Api, key: Lookup) -> Result<Found> {
    match s.query(DIRECTORY, Selection::Account(key)).await? {
        View::Account(v) => Ok(v),
        _ => Err(unavailable("unexpected account view")),
    }
}
pub(crate) async fn update(s: &Api, update: Update) -> Result<()> {
    s.send(
        DIRECTORY,
        format!("account/{}", Uuid::new_v4()),
        Operation::Account(update),
    )
    .await?;
    Ok(())
}
pub async fn human(s: &Api, h: &HeaderMap, mutating: bool) -> Result<(Account, Grant, String)> {
    let (token, kind) = if h.contains_key("authorization") {
        (bearer(h, "Bearer ")?, CredentialKind::Api)
    } else {
        let v = cookie(h, "brokkr_session").ok_or_else(unauthorized)?;
        if mutating {
            browser_write(s, h)?;
        }
        (v, CredentialKind::Browser)
    };
    let key = digest(token);
    let Found::Credential(Some((grant, account))) =
        lookup(s, Lookup::Credential(key.clone())).await?
    else {
        return Err(unauthorized());
    };
    if grant.kind != kind || grant.expires <= s.clock.now_millis() {
        return Err(unauthorized());
    }
    Ok((account, grant, key))
}
pub(crate) async fn audit_author(s: &Api, h: &HeaderMap) -> String {
    if let Some((name, _)) = crate::keycloak::identity(s, h) {
        name
    } else if let Ok((acct, _, _)) = human(s, h, false).await {
        format!("account/{}", acct.id)
    } else {
        "organization bootstrap".into()
    }
}
impl Api {
    pub async fn authorize(
        &self,
        org: &str,
        h: &HeaderMap,
        action: Action,
        mutating: bool,
    ) -> Result<()> {
        let bootstrap = self
            .config
            .organizations
            .get(org)
            .zip(bearer(h, "Bearer ").ok())
            .is_some_and(|(cfg, token)| {
                brando_crypto::constant_time_eq(cfg.admin_token.as_bytes(), token.as_bytes())
            });
        let role = if bootstrap {
            Role::Owner
        } else if let Some((_, groups)) = crate::keycloak::identity(self, h) {
            if mutating {
                browser_write(self, h)?;
            }
            *groups
                .get(org)
                .ok_or_else(|| Error(StatusCode::FORBIDDEN, "organization access denied".into()))?
        } else if let Some(tenant) = crate::viewer::tenant(self, h) {
            if tenant != org || mutating {
                return Err(Error(
                    StatusCode::FORBIDDEN,
                    "read-only organization access".into(),
                ));
            }
            Role::Viewer
        } else {
            let (account, _, _) = human(self, h, mutating).await?;
            account
                .groups
                .get(org)
                .filter(|g| {
                    self.config
                        .organizations
                        .get(org)
                        .is_none_or(|c| c.github_id == Some(g.provider))
                })
                .map(|g| g.role)
                .ok_or_else(|| Error(StatusCode::FORBIDDEN, "organization access denied".into()))?
        };
        if self.policy.allows(org, role, action)? {
            Ok(())
        } else {
            Err(Error(StatusCode::FORBIDDEN, "capability denied".into()))
        }
    }
    pub async fn known_org(&self, org: &str) -> Result<bool> {
        if self.config.organizations.contains_key(org) {
            return Ok(true);
        }
        Ok(matches!(
            lookup(self, Lookup::Namespace(org.into())).await?,
            Found::Namespace(true)
        ))
    }
}
async fn me(State(s): State<App>, h: HeaderMap) -> Result<Json<Value>> {
    if let Some((login, grants)) = crate::keycloak::identity(&s, &h) {
        let organizations: serde_json::Map<_, _> = grants
            .iter()
            .map(|(org, role)| (org.clone(), json!({"role":role})))
            .collect();
        return Ok(Json(json!({"login":login,"organizations":organizations})));
    }
    if let Some(org) = crate::viewer::tenant(&s, &h) {
        return Ok(Json(
            json!({"id":null,"login":"Local viewer","email":null,"organizations":{org:{"role":"viewer"}}}),
        ));
    }
    let (a, _, _) = human(&s, &h, false).await?;
    Ok(Json(
        json!({"id":a.id,"login":a.login,"email":a.email,"organizations":a.groups}),
    ))
}
async fn keys(State(s): State<App>, h: HeaderMap) -> Result<Json<Value>> {
    let (a, _, _) = human(&s, &h, false).await?;
    let Found::Keys(keys) = lookup(&s, Lookup::Keys(a.id)).await? else {
        return Err(unavailable("unexpected keys view"));
    };
    Ok(Json(
        json!({"keys":keys.into_iter().filter(|(_,g)|g.expires>s.clock.now_millis()).map(|(id,g)|json!({"id":id,"label":g.label,"expires_ms":g.expires})).collect::<Vec<_>>()}),
    ))
}
#[derive(Deserialize)]
struct NewKey {
    label: String,
    expires_ms: i64,
}
async fn issue(
    State(s): State<App>,
    h: HeaderMap,
    Json(input): Json<NewKey>,
) -> Result<Json<Value>> {
    let (a, g, _) = human(&s, &h, true).await?;
    if g.kind != CredentialKind::Browser {
        return Err(unauthorized());
    }
    if input.label.is_empty() || input.label.len() > 128 || input.expires_ms <= s.clock.now_millis()
    {
        return Err(bad("invalid key label or expiry"));
    }
    let token = value("bk_key_");
    let key = digest(&token);
    let grant = Grant {
        account: a.id,
        kind: CredentialKind::Api,
        expires: input.expires_ms,
        label: input.label,
    };
    update(
        &s,
        Update::Issued {
            digest: key.clone(),
            grant,
        },
    )
    .await?;
    Ok(Json(json!({"id":key,"token":token})))
}
async fn revoke(State(s): State<App>, Path(key): Path<String>, h: HeaderMap) -> Result<StatusCode> {
    let (a, g, _) = human(&s, &h, true).await?;
    if g.kind != CredentialKind::Browser {
        return Err(unauthorized());
    }
    if !matches!(lookup(&s,Lookup::Credential(key.clone())).await?,Found::Credential(Some((target,_))) if target.account==a.id && target.kind==CredentialKind::Api)
    {
        return Err(missing());
    }
    update(
        &s,
        Update::Revoked {
            account: a.id,
            digest: key,
        },
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

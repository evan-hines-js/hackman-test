//! The studio owns assignments and approvals. Authors supply only policy names and a reason.
use crate::{App, Error, Reply};
use anyhow::{Context, Result, bail, ensure};
use axum::{Json, extract::State, http::HeaderMap};
use playlet::{
    constraints::{Constraints, validate_policy},
    policy::Labels,
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub const FORMAT: &str = "application/vnd.hackman.security+json";

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    pub policies: Vec<String>,
    pub exemptions: Vec<String>,
    pub reason: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    // null makes a policy available on request, {} assigns it globally.
    selector: Option<Labels>,
    policy: Value,
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Catalog {
    labels: BTreeMap<String, Labels>,
    policies: BTreeMap<String, Rule>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Scope {
    pub profile_digest: String,
    pub image: String,
    pub model: String,
    pub version: i64,
    pub node: String,
    pub step: Option<usize>,
    pub profile: String,
}

pub struct Security {
    db: Mutex<Connection>,
    key: Option<String>,
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_secs() as i64
}
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
}
fn fingerprint(rule: &Rule) -> Result<String> {
    Ok(brando_crypto::sha256_hex(&serde_json::to_vec(rule)?))
}
impl Security {
    pub fn open(path: &Path, key: Option<String>) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS catalog(revision INTEGER PRIMARY KEY,body TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS requests(id INTEGER PRIMARY KEY,scope TEXT NOT NULL,policy TEXT NOT NULL,digest TEXT NOT NULL,reason TEXT NOT NULL,expires INTEGER,review TEXT NOT NULL DEFAULT '', UNIQUE(scope,policy,digest,reason));")?;
        db.execute("INSERT OR IGNORE INTO catalog VALUES(0,?1)",[json!({"labels":{},"policies":{"offline":{"selector":null,"policy":{"version":1,"network_policies":{}}}}}).to_string()])?;
        Ok(Self {
            db: Mutex::new(db),
            key: key.filter(|s| s.len() >= 32),
        })
    }
    fn admin(&self, h: &HeaderMap) -> Result<()> {
        let expected = self
            .key
            .as_deref()
            .context("Set HACKMAN_SECURITY_ADMIN_TOKEN to enable security administration")?;
        ensure!(
            h.get("x-hackman-security-token")
                .and_then(|h| h.to_str().ok())
                == Some(expected),
            "Security administrator credential required"
        );
        Ok(())
    }
    fn catalog(db: &Connection) -> Result<(i64, Catalog)> {
        let (r, s): (i64, String) = db.query_row(
            "SELECT revision,body FROM catalog ORDER BY revision DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((r, serde_json::from_str(&s)?))
    }
    pub fn resolve(
        &self,
        scope: &Scope,
        profile: &Value,
        req: &Request,
    ) -> Result<(Constraints, String)> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let (rev, cat) = Self::catalog(&tx)?;
        let labels = profile_labels(&cat, profile)?;
        let mut applied = vec![];
        let mut exempt = vec![];
        let mut pending = vec![];
        let mut expires_at = None;
        for n in req.policies.iter().chain(&req.exemptions) {
            ensure!(cat.policies.contains_key(n), "Unknown managed policy {n}");
        }
        let scope_json = serde_json::to_string(scope)?;
        for (name, rule) in &cat.policies {
            let matched = matches_labels(rule, &labels) || req.policies.contains(name);
            if matched && !req.exemptions.contains(name) {
                applied.push((name.clone(), rule.policy.clone()));
            }
            if !req.exemptions.contains(name) {
                continue;
            }

            ensure!(matched, "{name} is not assigned to this step");
            ensure!(
                !req.reason.trim().is_empty() && req.reason.len() <= 1000,
                "Provide an exemption reason (1–1000 characters)"
            );
            let hash = fingerprint(rule)?;
            tx.execute(
                "INSERT OR IGNORE INTO requests(scope,policy,digest,reason) VALUES(?,?,?,?)",
                params![scope_json, name, hash, req.reason],
            )?;
            let (id,expires):(i64,Option<i64>)=tx.query_row("SELECT id,expires FROM requests WHERE scope=? AND policy=? AND digest=? AND reason=?",params![scope_json,name,hash,req.reason],|r|Ok((r.get(0)?,r.get(1)?)))?;
            if let Some(expiry) = expires.filter(|t| *t > now()) {
                expires_at = Some(expires_at.unwrap_or(expiry).min(expiry));
                exempt.push(name.clone());
            } else {
                pending.push(id);
            }
        }
        tx.commit()?;
        ensure!(
            pending.is_empty(),
            "Security approval required for request(s) {pending:?}. Review in Security, then retry."
        );
        let names = applied
            .iter()
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        Ok((
            Constraints {
                labels,
                policies: applied,
                expires_at,
            },
            format!(
                "Security revision {rev} · {} · enforced [{}] · approved exceptions [{}]",
                scope.profile,
                names,
                exempt.join(", ")
            ),
        ))
    }
}
fn matches_labels(rule: &Rule, labels: &Labels) -> bool {
    rule.selector
        .as_ref()
        .is_some_and(|s| s.iter().all(|(k, v)| labels.get(k) == Some(v)))
}
fn profile_labels(cat: &Catalog, p: &Value) -> Result<Labels> {
    let mut labels: Labels = serde_json::from_value(p["labels"].clone())?;
    if let Some(extra) = cat
        .labels
        .get(p["profile"].as_str().context("Missing profile")?)
    {
        for (k, v) in extra {
            ensure!(
                valid_name(k) && valid_name(v) && labels.get(k).is_none_or(|old| old == v),
                "Invalid or conflicting profile label {k}"
            );
            labels.insert(k.clone(), v.clone());
        }
    }
    Ok(labels)
}
fn preview(cat: &Catalog, profiles: &[Value]) -> Result<Vec<Value>> {
    for name in cat.labels.keys() {
        ensure!(
            profiles.iter().any(|p| p["profile"] == *name),
            "Unknown profile {name}"
        );
    }
    for (n, r) in &cat.policies {
        ensure!(
            valid_name(n)
                && profiles.iter().all(|p| p["rules"]
                    .as_array()
                    .is_none_or(|rules| rules.iter().all(|rule| rule["name"] != *n))),
            "Invalid or reserved policy name {n}"
        );
        validate_policy(&r.policy)?;
        if let Some(s) = &r.selector {
            ensure!(
                s.iter().all(|(k, v)| valid_name(k) && valid_name(v)),
                "Invalid selector for {n}"
            );
        }
    }
    profiles
        .iter()
        .map(|p| {
            let mut p = p.clone();
            let labels = profile_labels(cat, &p)?;
            let selected: Vec<_> = cat
                .policies
                .iter()
                .filter(|(_, r)| matches_labels(r, &labels))
                .map(|(n, r)| (n.clone(), r.policy.clone()))
                .collect();
            p["managed"] = json!(selected.iter().map(|(n, _)| n).collect::<Vec<_>>());
            p["labels"] = json!(labels);
            Constraints {
                labels,
                policies: selected,
                expires_at: None,
            }
            .apply(&mut p["policy"])?;
            Ok(p)
        })
        .collect()
}
pub async fn view(State(a): State<App>) -> Reply {
    let db = a.security.db.lock().unwrap();
    let (revision, catalog) = Security::catalog(&db)?;
    let mut q = db
        .prepare(
            "SELECT id,scope,policy,reason,expires,review FROM requests ORDER BY id DESC LIMIT 250",
        )
        .map_err(anyhow::Error::from)?;
    let rows = q
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, String>(5)?,
            ))
        })
        .map_err(anyhow::Error::from)?;
    let mut requests = vec![];
    for row in rows {
        let (id, scope, policy, reason, expires, review) = row.map_err(anyhow::Error::from)?;
        requests.push(json!({"id":id,"scope":serde_json::from_str::<Value>(&scope).map_err(anyhow::Error::from)?,"policy":policy,"reason":reason,"expires":expires,"review":review}));
    }
    Ok(Json(
        json!({"revision":revision,"catalog":catalog,"profiles":preview(&catalog,&a.services.profiles)?,"requests":requests}),
    ))
}
#[derive(Deserialize)]
pub struct Change {
    revision: i64,
    catalog: Catalog,
}
pub async fn check(State(a): State<App>, Json(p): Json<Change>) -> Reply {
    Ok(Json(
        json!({"profiles":preview(&p.catalog,&a.services.profiles)?}),
    ))
}
pub async fn save(State(a): State<App>, headers: HeaderMap, Json(p): Json<Change>) -> Reply {
    a.security.admin(&headers)?;
    preview(&p.catalog, &a.services.profiles)?;
    let db = a.security.db.lock().unwrap();
    let (r, _) = Security::catalog(&db)?;
    if r != p.revision {
        return Err(Error(anyhow::anyhow!(
            "Security revision changed. Reload before applying."
        )));
    }
    db.execute(
        "INSERT INTO catalog VALUES(?,?)",
        params![
            r + 1,
            serde_json::to_string(&p.catalog).map_err(anyhow::Error::from)?
        ],
    )
    .map_err(anyhow::Error::from)?;
    Ok(Json(json!({"revision":r+1})))
}
#[derive(Deserialize)]
pub struct Decision {
    id: i64,
    expires: i64,
    reason: String,
}
pub async fn decide(State(a): State<App>, h: HeaderMap, Json(p): Json<Decision>) -> Reply {
    a.security.admin(&h)?;
    fn apply(sec: &Security, p: &Decision) -> Result<()> {
        ensure!(!p.reason.trim().is_empty(), "Record a review reason");
        ensure!(
            p.expires == 0 || p.expires > now(),
            "Choose a future expiry or revoke"
        );
        let db = sec.db.lock().unwrap();
        let (_, c) = Security::catalog(&db)?;
        let (n, d): (String, String) = db.query_row(
            "SELECT policy,digest FROM requests WHERE id=?",
            [p.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if p.expires > 0 && c.policies.get(&n).map(fingerprint).transpose()?.as_ref() != Some(&d) {
            bail!("Policy changed since this request");
        }
        db.execute(
            "UPDATE requests SET expires=?,review=? WHERE id=?",
            params![p.expires, p.reason, p.id],
        )?;
        Ok(())
    }
    apply(&a.security, &p)?;
    Ok(Json(json!({"updated":true})))
}

pub fn node_request(xml: &str, id: &str) -> Result<Request> {
    let doc = roxmltree::Document::parse(xml)?;
    let node = doc
        .descendants()
        .find(|n| {
            n.has_tag_name(("http://www.omg.org/spec/BPMN/20100524/MODEL", "serviceTask"))
                && n.attribute("id") == Some(id)
        })
        .context("Unknown published service step")?;
    let mut items = node.children().filter(|n| {
        n.has_tag_name((
            "http://www.omg.org/spec/BPMN/20100524/MODEL",
            "documentation",
        )) && n.attribute("textFormat") == Some(FORMAT)
    });
    let req = items
        .next()
        .map(|n| serde_json::from_str(n.text().unwrap_or("")))
        .transpose()?
        .unwrap_or_default();
    ensure!(
        items.next().is_none(),
        "Multiple security requests on one service step"
    );
    Ok(req)
}

impl Request {
    pub fn with_env(mut self, env: &Value) -> Result<Self> {
        if let Some(raw) = env.get("HACKMAN_SECURITY") {
            let r: Request = serde_json::from_str(
                raw.as_str()
                    .context("HACKMAN_SECURITY must be a literal JSON string")?,
            )
            .context("Invalid HACKMAN_SECURITY request")?;
            self.policies.extend(r.policies);
            self.exemptions.extend(r.exemptions);
            if !r.reason.is_empty() {
                self.reason = r.reason;
            }
        }
        Ok(self)
    }
}
pub fn published_plan(xml: &str, node_id: &str) -> Result<Value> {
    let doc = roxmltree::Document::parse(xml)?;
    let node = doc
        .descendants()
        .find(|n| n.tag_name().name() == "serviceTask" && n.attribute("id") == Some(node_id))
        .context("Unknown CI job")?;
    let plan = node
        .children()
        .find(|n| {
            n.tag_name().name() == "documentation"
                && matches!(
                    n.attribute("textFormat"),
                    None | Some("text/plain" | "application/vnd.hackman.actions")
                )
        })
        .context("Missing published CI plan")?;
    Ok(serde_json::to_value(serde_json::from_str::<
        gha::workflow::JobSpec,
    >(plan.text().unwrap_or(""))?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(step: usize) -> Scope {
        Scope {
            profile_digest: "base".into(),
            image: "pinned".into(),
            model: "release".into(),
            version: 1,
            node: "publish".into(),
            step: Some(step),
            profile: "actions".into(),
        }
    }
    #[test]
    fn expiry_revision_scope_and_revocation_are_enforced_at_dispatch() -> Result<()> {
        let security = Security::open(Path::new(":memory:"), None)?;
        let profile = json!({"profile":"actions","labels":{"workload":"ci"},"rules":[]});
        let req = Request {
            policies: vec!["offline".into()],
            exemptions: vec!["offline".into()],
            reason: "Publish".into(),
        };
        assert!(security.resolve(&scope(1), &profile, &req).is_err());
        {
            let db = security.db.lock().unwrap();
            db.execute("UPDATE requests SET expires=?", [now() + 600])?;
        }
        assert!(
            security
                .resolve(&scope(1), &profile, &req)?
                .0
                .policies
                .is_empty()
        );
        assert!(security.resolve(&scope(0), &profile, &req).is_err());
        let mut next = scope(1);
        next.version += 1;
        assert!(security.resolve(&next, &profile, &req).is_err());
        security
            .db
            .lock()
            .unwrap()
            .execute("UPDATE requests SET expires=?", [now() - 1])?;
        assert!(security.resolve(&scope(1), &profile, &req).is_err());
        security
            .db
            .lock()
            .unwrap()
            .execute("UPDATE requests SET expires=0", [])?;
        assert!(security.resolve(&scope(1), &profile, &req).is_err());
        let enforced = Request {
            policies: vec!["offline".into()],
            ..Request::default()
        };
        assert_eq!(
            security
                .resolve(&scope(0), &profile, &enforced)?
                .0
                .policies
                .len(),
            1
        );
        Ok(())
    }
    #[test]
    fn preview_and_admission_use_the_same_trusted_profile_labels() -> Result<()> {
        let security = Security::open(Path::new(":memory:"), None)?;
        let cat: Catalog = serde_json::from_value(
            json!({"labels":{"worker":{"tier":"limited"}},"policies":{"offline":{"selector":{"tier":"limited"},"policy":{"version":1,"network_policies":{}}}}}),
        )?;
        let p = json!({"profile":"worker","labels":{"env":"test"},"rules":[],"policy":{"version":1,"network_policies":{"allowed":{}}}});
        let projected = preview(&cat, std::slice::from_ref(&p))?.remove(0);
        security.db.lock().unwrap().execute(
            "INSERT INTO catalog VALUES(1,?)",
            [serde_json::to_string(&cat)?],
        )?;
        let (constraints, _) = security.resolve(&scope(0), &p, &Request::default())?;
        let mut effective = p["policy"].clone();
        constraints.apply(&mut effective)?;
        assert_eq!(projected["policy"], effective);
        assert_eq!(effective["network_policies"], json!({}));
        Ok(())
    }
}

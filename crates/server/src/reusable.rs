//! Read called workflow definitions from configured forges at an immutable commit.
use crate::{api::Api, config::Connection, webhook};
use anyhow::{Context, Result, ensure};
use brokkr_engine::calls::{Location, Resolver};
use serde_json::Value;
use std::borrow::Cow;

pub(crate) struct Forge<'a> {
    pub api: &'a Api,
    pub org: &'a str,
    pub caller: &'a str,
    pub connection: Option<&'a Connection>,
}
impl Resolver for Forge<'_> {
    async fn read(&self, location: &Location) -> Result<(String, String)> {
        let settings = self
            .api
            .config
            .organizations
            .get(self.org)
            .context("unknown organization")?;
        let repo = &location.repository;
        // Only the authenticated repository entry point may supply its forge credential.
        let bound = self.connection.filter(|conn| {
            repo == self.caller && conn.repository.as_ref().is_none_or(|bound| bound == repo)
        });
        let conn = match bound {
            Some(conn) => Cow::Borrowed(conn),
            None => Cow::Owned(Connection {
                origin: settings
                    .gitea_actions
                    .get(&repo.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or(url::Url::parse("https://github.com/")?),
                repository: None,
                webhook_secret: String::new(),
                api_token: None,
            }),
        };
        let (owner, name) = repo
            .split_once('/')
            .context("missing workflow repository")?;
        let sha = if is_commit(&location.revision) {
            location.revision.clone()
        } else {
            let path = if webhook::github(&conn) {
                vec!["commits", location.revision.as_str()]
            } else {
                vec!["git", "commits", location.revision.as_str()]
            };
            let url = webhook::url(&conn, owner, name, &path)
                .map_err(|err| anyhow::anyhow!("{}", err.1))?;
            let revision: Value = webhook::get(self.api, &conn, url)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let sha = revision["sha"]
                .as_str()
                .context("forge returned no workflow commit")?;
            ensure!(is_commit(sha), "invalid workflow commit");
            sha.to_owned()
        };
        let source = webhook::workflow_file(self.api, &conn, owner, name, &sha, &location.file)
            .await
            .map_err(|err| anyhow::anyhow!("{}", err.1))?;
        ensure!(source.len() <= 1024 * 1024, "workflow file exceeds 1 MiB");
        Ok((sha, source))
    }
}
fn is_commit(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

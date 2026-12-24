//! What a signed-in user does on HarnessTap Cloud (`src/services/cloud-client.ts`): the orgs and
//! the plugins of an account, and a new version of a plugin.
//!
//! A request that changes something is sent once. It is sent again only after a 401, which says
//! that the server did nothing, with a renewed token.

use std::path::Path;

use serde_json::{Value, json};

use crate::account::{Account, Run, ensure, force_refresh};
use crate::client::{Answer, Method, Request, Token, send};
use crate::encode_uri_component;

/// Why a request of an account did not end well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Message(String),
    /// The server refused what `action` asked.
    Refused {
        action: &'static str,
        status: u16,
        body: Option<Value>,
        request_id: Option<String>,
    },
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Message(message)
    }
}

/// A plugin to publish.
pub struct Publication<'a> {
    pub org: &'a str,
    pub catalog: &'a str,
    pub name: &'a str,
    pub summary: &'a str,
    /// `ApPackageEnvelope`.
    pub package: &'a Value,
}

/// A plugin as `GET /api/plugins` gives it.
struct Published {
    id: String,
    latest: Option<String>,
}

pub struct Session<'a> {
    accounts: &'a Path,
    name: Option<&'a str>,
    run: Run<'a>,
    account: Account,
}

/// `toSlug`.
pub fn to_slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_owned()
}

/// `nextPublishVersion`.
pub fn next_version(latest: Option<&str>) -> String {
    let first = || "1.0.0".to_owned();
    let Some(latest) = latest else {
        return first();
    };
    let mut parts = latest.splitn(3, '.');
    let whole = |text: &str| -> Option<u64> {
        let number = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        (number && (text == "0" || !text.starts_with('0'))).then(|| text.parse().ok())?
    };
    let (Some(major), Some(minor), Some(rest)) = (
        parts.next().and_then(whole),
        parts.next().and_then(whole),
        parts.next(),
    ) else {
        return first();
    };
    // What follows the patch number, a prerelease say, is left out.
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    // A leading zero is the whole number, as in the original's expression.
    let digits = if rest.starts_with('0') { 1 } else { digits };
    match whole(&rest[..digits]).and_then(|patch| patch.checked_add(1)) {
        Some(patch) => format!("{major}.{minor}.{patch}"),
        None => first(),
    }
}

impl<'a> Session<'a> {
    /// The session of the account `name`, else of the default one. `None`: there is none.
    pub fn open(
        accounts: &'a Path,
        name: Option<&'a str>,
        run: Run<'a>,
    ) -> Result<Option<Self>, String> {
        let account = ensure(accounts, name, &run)?;
        Ok(account.map(|account| Session {
            accounts,
            name,
            run,
            account,
        }))
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn run(&self) -> &Run<'a> {
        &self.run
    }

    /// `listOrgs`.
    pub fn orgs(&mut self) -> Result<Vec<Value>, String> {
        let body = self.read("/api/me/orgs", "listOrgs")?;
        list(&body, "orgs").ok_or_else(|| unreadable("orgs"))
    }

    /// `planPublish(...).nextVersion`.
    pub fn plan(&mut self, org: &str, catalog: &str, name: &str) -> Result<String, String> {
        let slug = slug_of(name)?;
        let org = self.org_id(org)?;
        let published = self.published(&org, catalog, &slug)?;
        Ok(next_version(published.and_then(|p| p.latest).as_deref()))
    }

    /// `publishPackage`: the version the server gave it.
    pub fn publish(&mut self, what: &Publication) -> Result<String, Failure> {
        let slug = slug_of(what.name)?;
        let org = self.org_id(what.org)?;
        let mut published = self.published(&org, what.catalog, &slug)?;
        if published.is_none() {
            let answer = self.change(
                Method::Post,
                &json!({
                    "orgId": org, "name": what.name, "slug": slug,
                    "summary": what.summary, "catalogSlug": what.catalog,
                }),
            )?;
            published = if answer.status == 409 {
                // Someone made it since the list was read.
                self.published(&org, what.catalog, &slug)?
            } else if answer.ok() {
                let body = answer.json().unwrap_or_default();
                Some(plugin(&body["plugin"]).ok_or_else(|| unreadable("plugin"))?)
            } else {
                None
            };
            if published.is_none() {
                return Err(refused("create plugin failed", answer));
            }
        }
        let Some(Published { id, latest }) = published else {
            return Err(unreadable("plugin").into());
        };
        let answer = self.change(
            Method::Patch,
            &json!({
                "orgId": org, "pluginId": id, "version": next_version(latest.as_deref()),
                "summary": what.summary, "package": what.package,
            }),
        )?;
        if !answer.ok() {
            return Err(refused("publish failed", answer));
        }
        let body = answer.json().unwrap_or_default();
        // It is stored in the library, and printed.
        let version = body["version"]["version"].as_str().filter(|version| {
            let part = |c: char| c.is_ascii_alphanumeric() || ".+-".contains(c);
            version.starts_with(|c: char| c.is_ascii_digit()) && version.chars().all(part)
        });
        version.map(str::to_owned).ok_or_else(|| {
            let message =
                "The plugin was published, but the version the server gave it cannot be read";
            message.to_owned().into()
        })
    }

    /// `duplicateCatalogPlugin`: the server copies the profile `source` (org, catalog, slug) to
    /// a catalog and publishes it. `None`: this server cannot.
    pub fn duplicate(&mut self, source: [&str; 3], body: &Value) -> Result<Option<Value>, Failure> {
        let [org, catalog, slug] = source.map(encode_uri_component);
        let path = format!("/api/catalogs/{org}/{catalog}/plugins/{slug}/duplicate");
        let answer = self.request(Method::Post, &path, Some(body))?;
        if answer.ok() {
            let told = answer.json().filter(|v| v["selector"].is_string());
            return Ok(Some(told.ok_or_else(|| unreadable("answer"))?));
        }
        // A server without the endpoint gives no error code; a hidden source comes with one.
        let coded = answer
            .json()
            .is_some_and(|b| b["error"]["code"].is_string() || b["error"].is_string());
        if matches!(answer.status, 404 | 405 | 501) && !coded {
            return Ok(None);
        }
        Err(refused("duplicate failed", answer))
    }

    fn org_id(&mut self, slug: &str) -> Result<String, String> {
        let orgs = self.orgs()?;
        let org = orgs.iter().find(|org| org["slug"] == slug);
        org.and_then(|org| org["id"].as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("Organization not found: {slug}"))
    }

    fn published(
        &mut self,
        org: &str,
        catalog: &str,
        slug: &str,
    ) -> Result<Option<Published>, String> {
        let path = format!("/api/plugins?orgId={}", encode_uri_component(org));
        let body = self.read(&path, "list plugins")?;
        let rows = list(&body, "plugins").ok_or_else(|| unreadable("plugins"))?;
        let found = rows
            .iter()
            .find(|row| row["slug"] == slug && row["catalogSlug"] == catalog);
        found
            .map(|row| plugin(row).ok_or_else(|| unreadable("plugins")))
            .transpose()
    }

    /// A GET that has to end well.
    fn read(&mut self, path: &str, action: &str) -> Result<Value, String> {
        let answer = self.request(Method::Get, path, None)?;
        if !answer.ok() {
            return Err(format!("{action} failed: {}", answer.status));
        }
        answer.json().ok_or_else(|| unreadable("answer"))
    }

    fn change(&mut self, method: Method, body: &Value) -> Result<Answer, String> {
        self.request(method, "/api/plugins", Some(body))
    }

    /// One request, sent again with a new token when the server does not take the one it got.
    fn request(
        &mut self,
        method: Method,
        path: &str,
        json: Option<&Value>,
    ) -> Result<Answer, String> {
        let url = format!("{}{path}", self.account.base_url);
        let answer = self.send(method, &url, json)?;
        if answer.status != 401 {
            return Ok(answer);
        }
        let rejected = self.account.access_token.clone();
        match force_refresh(self.accounts, self.name, &rejected, &self.run)? {
            // The token goes to the server that refused the first one, and to no other.
            Some(account) if account.base_url == self.account.base_url => {
                self.account = account;
                self.send(method, &url, json)
            }
            _ => Ok(answer),
        }
    }

    fn send(&self, method: Method, url: &str, json: Option<&Value>) -> Result<Answer, String> {
        let request = Request {
            token: Some(Token {
                value: &self.account.access_token,
                base_url: &self.account.base_url,
            }),
            json,
            ..Request::new(method, url)
        };
        send(&request, self.run.cli_version, self.run.env).map_err(|message| match method {
            Method::Get => message,
            _ => format!(
                "{message}\nThe server may have received the request: check the catalog before you publish again."
            ),
        })
    }
}

/// The slug of a plugin's name. The original asks for an empty one.
fn slug_of(name: &str) -> Result<String, String> {
    Some(to_slug(name))
        .filter(|slug| !slug.is_empty())
        .ok_or_else(|| {
            "A plugin needs a letter from a to z or a digit in its name to be published".to_owned()
        })
}

fn plugin(row: &Value) -> Option<Published> {
    Some(Published {
        id: row["id"].as_str().filter(|id| !id.is_empty())?.to_owned(),
        latest: row["latestVersion"].as_str().map(str::to_owned),
    })
}

fn list(body: &Value, key: &str) -> Option<Vec<Value>> {
    body.get(key)?.as_array().cloned()
}

fn unreadable(what: &str) -> String {
    format!("The server's {what} cannot be read")
}

fn refused(action: &'static str, answer: Answer) -> Failure {
    Failure::Refused {
        action,
        status: answer.status,
        body: answer.json(),
        request_id: answer.request_id,
    }
}

#[cfg(test)]
mod tests {
    use super::{next_version, to_slug};

    #[test]
    fn a_name_becomes_a_slug() {
        for (name, slug) in [
            ("My Plugin", "my-plugin"),
            ("--a__b--", "a-b"),
            ("été 2", "t-2"),
            ("日本", ""),
        ] {
            assert_eq!(to_slug(name), slug);
        }
    }

    #[test]
    fn the_next_version_adds_one_to_the_patch() {
        for (latest, next) in [
            (None, "1.0.0"),
            (Some("1.4.9"), "1.4.10"),
            (Some("2.0.0-beta.1"), "2.0.1"),
            (Some("01.2.3"), "1.0.0"),
            (Some("1.2"), "1.0.0"),
            (Some("latest"), "1.0.0"),
        ] {
            assert_eq!(next_version(latest), next, "{latest:?}");
        }
    }
}

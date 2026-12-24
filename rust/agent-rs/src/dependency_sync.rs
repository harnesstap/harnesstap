//! `ht resource sync` (`src/services/resource-sync-install.ts`): the library's marketplace
//! resources read again from what is installed. A plugin another one depends on is installed
//! first when it is not there yet.
//!
//! Every plugin is synced on its own: one that cannot be is reported and the others go on.

use models_rs::Ctx as Model;
use models_rs::resource::{
    ConflictPolicy, ListFilters, ResolveMode, Resource, ResourceLookup, list_linked_resources,
    list_resources, resolve_resource,
};
use plugin_model_rs::composition::format_plugin_ref;
use plugin_model_rs::dependency::parse_dependency_ref;
use plugin_model_rs::list_plugins;
use serde_json::{Value, json};

use crate::Ctx;
use crate::host_pins::{declared, wanted};
use crate::host_plugin_source::Host;
use crate::marketplaces;
use crate::resource_sync::{Options, Synced, installed, is_authored, sync_linked, sync_plugin};

/// What to sync, and how.
pub struct Sync<'a> {
    pub selector: Option<&'a str>,
    /// What a changed definition does to the library's. `None`: a plugin that has one is
    /// reported, and a resource on its own is left as it is.
    pub policy: Option<ConflictPolicy>,
    pub force: bool,
    pub dry_run: bool,
}

pub struct Failure {
    /// The dependency, as `name@marketplace`.
    pub reference: String,
    pub reason: String,
    /// Whether it was the install that failed.
    pub install: bool,
}

/// `SyncLinkedResourcesResult`.
#[derive(Default)]
pub struct Report {
    pub checked: usize,
    pub updated: Vec<Resource>,
    pub stale: Vec<(Resource, String)>,
    pub unchanged: Vec<Resource>,
    pub skipped: Vec<Resource>,
    pub failed: Vec<Failure>,
    /// The marketplaces added to the settings, with their source.
    pub added: Vec<(String, String)>,
}

pub enum SyncError {
    NotFound,
    Ambiguous(Vec<Resource>),
    /// The resource named has no upstream.
    NotLinked(Box<Resource>),
    Failed(String),
}

impl From<String> for SyncError {
    fn from(message: String) -> Self {
        SyncError::Failed(message)
    }
}

impl Report {
    fn take(&mut self, synced: Synced) {
        self.checked += synced.checked;
        self.updated.extend(synced.updated);
        self.stale.extend(synced.stale);
        self.unchanged.extend(synced.unchanged);
        self.skipped.extend(synced.skipped);
    }

    fn fail(&mut self, reference: &str, reason: String, install: bool) {
        self.failed.push(Failure {
            reference: reference.to_owned(),
            reason,
            install,
        });
    }

    pub fn to_value(&self) -> Value {
        let stale = self.stale.iter();
        let mut value = json!({
            "checked": self.checked,
            "updated": self.updated,
            "stale": stale
                .map(|(resource, reason)| json!({ "resource": resource, "reason": reason }))
                .collect::<Vec<Value>>(),
            "unchanged": self.unchanged,
            "skipped": self.skipped,
        });
        if !self.failed.is_empty() {
            let failed = self.failed.iter();
            value["failed"] = failed
                .map(|f| json!({ "ref": f.reference, "reason": f.reason }))
                .collect();
        }
        value
    }
}

/// `marketplaceDependencySelectorRef`.
fn dependency(selector: &str) -> Option<&str> {
    let reference = ["plugin:", "plugin_pin:"]
        .iter()
        .find_map(|prefix| selector.strip_prefix(prefix))
        .unwrap_or(selector);
    (parse_dependency_ref(reference).source_kind == "marketplace").then_some(reference)
}

struct Run<'a> {
    ctx: &'a Ctx<'a>,
    mctx: &'a Model<'a>,
    host: Host<'a>,
    sync: &'a Sync<'a>,
    report: Report,
}

impl Run<'_> {
    fn options(&self, absent: ConflictPolicy) -> Options {
        Options {
            policy: self.sync.policy.unwrap_or(absent),
            dry_run: self.sync.dry_run,
            force: self.sync.force,
        }
    }

    fn plugin(&mut self, pin: &Resource, fetched: Option<String>) {
        let options = self.options(ConflictPolicy::Fail);
        match sync_plugin(self.mctx, &self.host, pin, fetched, &options) {
            Ok(synced) => self.report.take(synced),
            Err(message) => {
                self.report.checked += 1;
                self.report.fail(&format_plugin_ref(pin), message, false);
            }
        }
    }

    /// Where a plugin of the library says the marketplace `name` is.
    fn declared(&self, name: &str) -> Result<Option<String>, String> {
        Ok(list_plugins(self.mctx)?
            .iter()
            .find_map(|plugin| declared(&self.host, plugin.claude.as_ref(), name)))
    }

    /// The version of `reference` that `pin` asks for, installed: its folder.
    fn install(&mut self, reference: &str, pin: &Resource) -> Result<String, String> {
        let marketplace = parse_dependency_ref(reference).namespace;
        if !self.host.knows(&marketplace) {
            let Some(url) = self.declared(&marketplace)? else {
                return Err(unknown(&marketplace));
            };
            marketplaces::register(self.ctx, &self.host.dir, &marketplace, &url)?;
            self.report.added.push((marketplace, url));
        }
        let constraint = pin.metadata["version_constraint"].as_str();
        self.host
            .install_pin(self.mctx, reference, constraint.and_then(wanted))
            .map(|(_, path)| path)
            .map_err(|message| format!("could not install {reference}: {message}"))
    }

    fn dependencies(&mut self, reference: &str, pins: &[Resource]) -> Result<(), String> {
        for pin in pins {
            let held = installed(self.mctx, &self.host, reference, pin)?;
            if held.is_some() || self.sync.dry_run {
                self.plugin(pin, held);
                continue;
            }
            match self.install(reference, pin) {
                Ok(path) => self.plugin(pin, Some(path)),
                Err(reason) => {
                    self.report.checked += 1;
                    self.report.stale.push((pin.clone(), reason.clone()));
                    self.report.fail(reference, reason, true);
                }
            }
        }
        Ok(())
    }

    /// Why there is nothing to install for a plugin nothing depends on.
    fn undeclared(&mut self, reference: &str) -> Result<(), String> {
        let parsed = parse_dependency_ref(reference);
        let (name, marketplace) = (&parsed.name, &parsed.namespace);
        let known = self.host.knows(marketplace);
        let reason = if !known && self.declared(marketplace)?.is_none() {
            unknown(marketplace)
        } else if known && self.host.lists(marketplace, name, !self.sync.dry_run) == Some(false) {
            format!("Plugin {name} not found in marketplace {marketplace}")
        } else if self.report.checked == 0 {
            format!(
                "no plugin depends on {reference}, so there is nothing to install. Add it with ht plugin add {reference} --to <plugin>, then run this command again"
            )
        } else {
            return Ok(());
        };
        self.report.fail(reference, reason, true);
        Ok(())
    }

    fn linked(&mut self, selector: Option<&str>) -> Result<(), String> {
        let options = self.options(ConflictPolicy::Skip);
        let synced = sync_linked(self.mctx, &self.host, selector, &options)?;
        self.report.take(synced);
        Ok(())
    }

    fn all(&mut self) -> Result<(), String> {
        for pin in plugins(self.mctx)? {
            if !is_authored(self.mctx, &pin)? {
                self.plugin(&pin, None);
            }
        }
        self.linked(None)
    }

    fn named(&mut self, selector: &str) -> Result<(), SyncError> {
        let reference = dependency(selector);
        if let Some(reference) = reference {
            let mut pins = plugins(self.mctx)?;
            pins.retain(|pin| pin.origin_ref == reference);
            if !pins.is_empty() {
                return Ok(self.dependencies(reference, &pins)?);
            }
        }
        let found = resolve_resource(self.mctx, selector, ResolveMode::Compose);
        match (found.map_err(String::from)?, reference) {
            (ResourceLookup::Found { resource }, _) if resource.resource_type == "plugin" => {
                self.plugin(&resource, None);
            }
            (found, reference) => {
                let linked = list_linked_resources(self.mctx, Some(selector));
                if !linked.map_err(String::from)?.is_empty() {
                    self.linked(Some(selector))?;
                } else if reference.is_none() {
                    return Err(match found {
                        ResourceLookup::NotFound => SyncError::NotFound,
                        ResourceLookup::Ambiguous { matches } => SyncError::Ambiguous(matches),
                        ResourceLookup::Found { resource } => SyncError::NotLinked(resource),
                    });
                }
            }
        }
        if let Some(reference) = reference {
            self.undeclared(reference)?;
        }
        Ok(())
    }
}

fn unknown(marketplace: &str) -> String {
    format!(
        "marketplace {marketplace} is not configured. Add it with ht marketplace add <git-url> --name {marketplace}, then run this command again"
    )
}

fn plugins(mctx: &Model) -> Result<Vec<Resource>, String> {
    let filters = ListFilters {
        resource_type: Some("plugin"),
        include_composition: true,
        ..ListFilters::default()
    };
    Ok(list_resources(mctx, &filters)?)
}

/// `syncResourcesInstallingDependencies`.
pub fn sync(ctx: &Ctx, mctx: &Model, sync: &Sync) -> Result<Report, SyncError> {
    let mut run = Run {
        ctx,
        mctx,
        host: Host::of(ctx),
        sync,
        report: Report::default(),
    };
    match sync.selector {
        None => run.all()?,
        Some(selector) => run.named(selector)?,
    }
    Ok(run.report)
}

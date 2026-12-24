//! The catalog a command talks to: its address, the account and the user's catalogs
//! (`resolveCatalogAccess` and `resolveCatalogScope`).

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use cloud_rs::account::Run;
use cloud_rs::catalog::Catalog;
use emit_rs::js::trim;

use super::Ctx;
use crate::Host;
use crate::catalog_config::{CatalogConfig, OPEN_ORGS, slug};

/// `isPublicCatalogEnabled`.
pub(crate) fn public_enabled(host: &dyn Host, config: &CatalogConfig) -> bool {
    let off = |v: String| matches!(trim(&v).to_lowercase().as_str(), "0" | "false" | "no");
    config.settings.public_catalog && !host.var("HARNESSTAP_PUBLIC_CATALOG").is_some_and(off)
}

/// The orgs of the user's catalogs.
pub(crate) fn scope_orgs(config: &CatalogConfig) -> Vec<String> {
    let mut orgs: Vec<String> = OPEN_ORGS.iter().map(|o| (*o).to_owned()).collect();
    for org in config.settings.connected_orgs.iter().map(|o| slug(o)) {
        if !orgs.contains(&org) {
            orgs.push(org);
        }
    }
    orgs
}

pub(crate) fn settings(ctx: &Ctx) -> Result<CatalogConfig, String> {
    CatalogConfig::load(&db_rs::paths::harnesstap_dir(ctx))
        .ok_or_else(|| "The settings file cannot be used: it does not hold an object".to_owned())
}

/// What one run tells the client: `go` with the address of the server and the accounts file.
pub(crate) fn with_run<T>(
    ctx: &Ctx,
    config: &CatalogConfig,
    base_url: Option<&str>,
    go: impl FnOnce(&str, &Path, Run) -> T,
) -> T {
    let env = |name: &str| ctx.host.var(name);
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let root = config.base_url(base_url, env("HARNESSTAP_CLOUD_URL").as_deref());
    let version = crate::package_version();
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let run = Run {
        cli_version: &version,
        env: &env,
        now: now.unwrap_or_default().as_secs() as i64,
    };
    let accounts = db_rs::paths::posix_join(&[&dir, "cloud-accounts.json"]);
    go(&root, Path::new(&accounts), run)
}

/// `go` with the catalog of `account` (else of the default account, else the public one).
pub(crate) fn with_catalog<T>(
    ctx: &Ctx,
    account: Option<&str>,
    base_url: Option<&str>,
    go: impl FnOnce(&mut Catalog, &CatalogConfig) -> Result<T, String>,
) -> Result<T, String> {
    let config = settings(ctx)?;
    with_run(ctx, &config, base_url, |root, accounts, run| {
        let account = account.filter(|a| !a.is_empty());
        go(&mut Catalog::open(root, accounts, account, run), &config)
    })
}

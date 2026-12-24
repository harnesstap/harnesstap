//! A plugin package an apply names by its URL or by its path (`fetchPluginExportToTempFile` in
//! `src/services/plugin-source.ts`, the `plugin-export` case of `resolveApplyRootSelectors`).
//!
//! A URL is an `.ap.json` envelope, asked for without any account, over https or from this
//! machine. The package is read and checked whole before the library or its files change.

use apm_bundle_rs::ap_import::{
    CreatedFiles, ImportApPackageOptions, import_ap_package_files, installed_from,
};
use apm_bundle_rs::ap_package::parse_ap_package_files;
use apm_bundle_rs::{
    ApPackageFiles, bytes_from_package_files, load_verified_package_files, parse_ap_envelope,
    verify_packed_bundle_bytes,
};
use cloud_rs::client::{MAX_PACKAGE_BYTES, Method, Request, over_https_or_local, send};
use models_rs::resource::UpsertResourceInput;
use plugin_model_rs::{get_plugin_resources, resolve_plugin_selector};

use super::Ctx;
use crate::plugin_apply_source::{Refusal, is_plugin_url};

fn download(ctx: &Ctx, url: &str) -> Result<ApPackageFiles, String> {
    if !over_https_or_local(url) {
        return Err("A plugin is only downloaded over https.".to_owned());
    }
    let request = Request {
        third_party: true,
        limit: MAX_PACKAGE_BYTES,
        ..Request::new(Method::Get, url)
    };
    let env = |name: &str| ctx.host.var(name);
    let answer = send(&request, &crate::package_version(), &env)?;
    if !answer.ok() {
        let status = answer.status;
        return Err(format!("Failed to fetch plugin export ({status}): {url}"));
    }
    let text = String::from_utf8(answer.body)
        .map_err(|_| format!("The plugin export is not text: {url}"))?;
    parse_ap_envelope(&text, url).map_err(|e| e.message())
}

/// Whether the plugin `id` has the resources of a package, and no other.
fn holds(mctx: &models_rs::Ctx, id: &str, packed: &[UpsertResourceInput]) -> Result<bool, String> {
    let held = get_plugin_resources(mctx, id)?;
    let same = |input: &UpsertResourceInput| {
        held.iter().any(|one| {
            let one = &one.resource;
            one.resource_type == input.resource_type
                && one.name == input.name
                && one.content.trim() == input.content.trim()
                && one.metadata == input.metadata
        })
    };
    Ok(held.len() == packed.len() && packed.iter().all(same))
}

/// The id of the plugin `source` holds, with the files the import made. A plugin the library
/// already has in that version is used when it came from the same files and still holds the same
/// resources.
pub(super) fn import(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    source: &str,
) -> Result<(String, Option<CreatedFiles>), Refusal> {
    let files = if is_plugin_url(source) {
        download(ctx, source)?
    } else {
        let cwd = ctx
            .host
            .cwd()
            .ok_or("The current folder is gone.".to_owned())?;
        let path = db_rs::paths::posix_resolve(&cwd, source);
        load_verified_package_files(&path).map_err(|e| e.message())?
    };
    bytes_from_package_files(&files)
        .and_then(|bytes| verify_packed_bundle_bytes(&bytes))
        .map_err(|e| e.message())?;
    let package = parse_ap_package_files(&files).map_err(|e| e.message())?;
    let selector = match package.version.as_str() {
        "" => package.source_name.clone(),
        version => format!("{}@{version}", package.source_name),
    };
    if let Some(held) = resolve_plugin_selector(mctx, &selector)? {
        if !installed_from(mctx, &held.name, &held.version, &files)?
            || !holds(mctx, &held.id, &package.resources)?
        {
            return Err(Refusal {
                message: format!("{selector} is already in the library with other content."),
                hints: vec![
                    format!("Apply the one you have: ht apply {selector}"),
                    format!("Or delete it first: ht plugin delete {selector}"),
                ],
            });
        }
        return Ok((held.id, None));
    }
    let options = ImportApPackageOptions {
        whole: true,
        ..ImportApPackageOptions::default()
    };
    let imported = import_ap_package_files(mctx, &files, &options);
    let imported = imported.map_err(|e| e.message())?;
    Ok((imported.plugin.id, Some(imported.created)))
}

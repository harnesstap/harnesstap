//! `lockfile_rs::PluginLookup` on the real plugin model: what `lockfile.ts` reads through
//! `getPluginById`, `getPluginResources`, `recoverOriginLocator` and `canonicalApmRepoUrl`.

use crate::git_resolve::canonical_apm_repo_url;
use lockfile_rs::{LockError, OriginLocator, PluginLookup, PluginOrigin};
use models_rs::Ctx;
use models_rs::resource::Resource;
use plugin_model_rs::origin_locator::{self, OriginLocator as ModelLocator};
use plugin_model_rs::{get_plugin_by_id, get_plugin_resources};

/// The plugin model behind a database context.
pub struct ModelLookup<'a> {
    pub ctx: &'a Ctx<'a>,
}

fn model_error(e: impl std::fmt::Display) -> LockError {
    LockError::Model(e.to_string())
}

impl PluginLookup for ModelLookup<'_> {
    fn plugin(&self, plugin_id: &str) -> Result<Option<PluginOrigin>, LockError> {
        Ok(get_plugin_by_id(self.ctx, plugin_id)
            .map_err(model_error)?
            .map(|p| PluginOrigin {
                origin_locator: p.origin_locator,
                origin_fingerprint: p.origin_fingerprint,
                origin_fingerprint_kind: p.origin_fingerprint_kind,
            }))
    }

    fn plugin_resources(&self, plugin_id: &str) -> Result<Vec<Resource>, LockError> {
        Ok(get_plugin_resources(self.ctx, plugin_id)
            .map_err(model_error)?
            .into_iter()
            .map(|attached| attached.resource)
            .collect())
    }

    fn recover_origin_locator(&self, plugin_id: &str) -> Result<Option<OriginLocator>, LockError> {
        let Some(plugin) = get_plugin_by_id(self.ctx, plugin_id).map_err(model_error)? else {
            return Ok(None);
        };
        Ok(origin_locator::recover_origin_locator(self.ctx, &plugin)
            .map_err(model_error)?
            .map(|locator| match locator {
                ModelLocator::Git { url, git_ref } => OriginLocator::Git { url, git_ref },
                _ => OriginLocator::Other,
            }))
    }

    fn canonical_apm_repo_url(&self, url: &str) -> String {
        canonical_apm_repo_url(url)
    }
}

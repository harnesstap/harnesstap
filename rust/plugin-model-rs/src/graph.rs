//! `resolvePluginGraph` (`src/services/plugin-resolver.ts`): the local plugins a set of
//! selectors needs, dependencies first.

use models_rs::Ctx;
use resolve_rs::plugin_constraints::satisfies_constraint;

use crate::{
    Plugin, PluginSelector, get_plugin, list_plugin_dependencies, parse_plugin_selector_string,
};

/// Why a graph did not resolve.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphError {
    /// The message `resolvePluginGraph` throws.
    Unresolved(String),
    /// A database or constraint error, whose wording may differ from the original's.
    Failed(String),
}

impl From<String> for GraphError {
    fn from(message: String) -> Self {
        GraphError::Failed(message)
    }
}

struct Walk<'a> {
    ctx: &'a Ctx<'a>,
    /// Dependencies before dependents, one plugin per name.
    order: Vec<Plugin>,
    visiting: Vec<String>,
}

impl Walk<'_> {
    fn resolved(&self, name: &str) -> Option<&Plugin> {
        self.order.iter().find(|p| p.name == name)
    }

    fn dependencies(&mut self, plugin: &Plugin, name: &str) -> Result<(), GraphError> {
        self.visiting.push(name.to_owned());
        for dep in list_plugin_dependencies(self.ctx, &plugin.id)? {
            let constraint = Some(dep.version_constraint.as_str());
            self.by_name(&dep.dependency_name, constraint, name)?;
        }
        self.visiting.pop();
        Ok(())
    }

    fn by_name(
        &mut self,
        name: &str,
        constraint: Option<&str>,
        requested_by: &str,
    ) -> Result<(), GraphError> {
        let constraint = constraint.filter(|c| !c.is_empty());
        if self.visiting.iter().any(|v| v == name) {
            return Err(GraphError::Unresolved(format!(
                "Plugin dependency cycle detected: {} \u{2192} {name}",
                self.visiting.join(" \u{2192} ")
            )));
        }
        if let Some(cached) = self.resolved(name) {
            if let Some(constraint) = constraint
                && !satisfies_constraint(constraint, &cached.version)?
            {
                return Err(GraphError::Unresolved(format!(
                    "Plugin \"{name}\" was resolved to version {} but \"{requested_by}\" requires \"{constraint}\": conflicting constraints",
                    cached.version
                )));
            }
            return Ok(());
        }
        let selector = match constraint {
            Some(constraint) => format!("{name}@{constraint}"),
            None => name.to_owned(),
        };
        let Some(plugin) = get_plugin(self.ctx, &selector)? else {
            let matching = constraint.map_or(String::new(), |c| format!(" matching \"{c}\""));
            return Err(GraphError::Unresolved(format!(
                "No compatible version found for plugin \"{name}\"{matching} (required by \"{requested_by}\")"
            )));
        };
        // The original caches by the requested name; a plugin found under another one (an id)
        // would be cached twice.
        if plugin.name != name {
            return Err(GraphError::Failed(format!("{name} names {}", plugin.name)));
        }
        self.dependencies(&plugin, name)?;
        self.order.push(plugin);
        Ok(())
    }

    fn selector(&mut self, selector: &str) -> Result<(), GraphError> {
        match parse_plugin_selector_string(selector) {
            PluginSelector::Id { .. } => {
                let Some(plugin) = get_plugin(self.ctx, selector)? else {
                    return Err(GraphError::Unresolved(format!(
                        "No plugin found with id \"{selector}\""
                    )));
                };
                if let Some(cached) = self.resolved(&plugin.name) {
                    if cached.id != plugin.id {
                        return Err(GraphError::Unresolved(format!(
                            "Plugin \"{}\" was resolved to version {} (id: {}) but an explicit id selector \"{selector}\" targets version {} (id: {}): conflicting selectors",
                            plugin.name, cached.version, cached.id, plugin.version, plugin.id
                        )));
                    }
                    return Ok(());
                }
                let name = plugin.name.clone();
                self.dependencies(&plugin, &name)?;
                self.order.push(plugin);
                Ok(())
            }
            PluginSelector::NameVersion { name, constraint } => {
                self.by_name(&name, Some(&constraint), "<root>")
            }
            PluginSelector::Name { name } => self.by_name(&name, None, "<root>"),
        }
    }
}

/// `resolvePluginGraph(selectors).resolved`.
pub fn resolve_plugin_graph(ctx: &Ctx, selectors: &[String]) -> Result<Vec<Plugin>, GraphError> {
    let mut walk = Walk {
        ctx,
        order: Vec::new(),
        visiting: Vec::new(),
    };
    for selector in selectors {
        walk.selector(selector)?;
    }
    Ok(walk.order)
}

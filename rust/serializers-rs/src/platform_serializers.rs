//! `src/services/platform-serializers.ts`: the serializer for a platform id, and the
//! serializer step of `attachResourceOwnership` (`materialization-ownership.ts`) on it.

use crate::base::SerializeOptions;
use crate::claude_code::ClaudeCodeSerializer;
use crate::codex::CodexSerializer;
use crate::copilot::CopilotSerializer;
use crate::cursor::CursorSerializer;
use crate::deepseek_harness::DeepSeekHarnessSerializer;
use crate::gemini_cli::GeminiCliSerializer;
use crate::generic_agents::GenericAgentsSerializer;
use crate::goose::GooseSerializer;
use crate::grok_build::GrokBuildSerializer;
use crate::hermes_agent::HermesAgentSerializer;
use crate::js::JsResult;
use crate::minimax_code::MiniMaxCodeSerializer;
use crate::muse_code::MuseCodeSerializer;
use crate::opencode::OpenCodeSerializer;
use fs_layer_rs::materialization_ownership::ResourcePathSerializer;
use models_rs::resource::Resource;
use serde_json::Value;

/// `PlatformSerializer`, one per platform.
pub enum PlatformSerializer {
    ClaudeCode(ClaudeCodeSerializer),
    Cursor(CursorSerializer),
    Codex(CodexSerializer),
    Goose(GooseSerializer),
    OpenCode(OpenCodeSerializer),
    Copilot(CopilotSerializer),
    GeminiCli(GeminiCliSerializer),
    GrokBuild(GrokBuildSerializer),
    DeepSeekHarness(DeepSeekHarnessSerializer),
    MuseCode(MuseCodeSerializer),
    MiniMaxCode(MiniMaxCodeSerializer),
    HermesAgent(HermesAgentSerializer),
    Generic(GenericAgentsSerializer),
}

/// `getPlatformSerializer`: a dedicated serializer, else the generic agents one (which
/// throws for an id the registry does not know).
pub fn get_platform_serializer(platform_id: &str) -> JsResult<PlatformSerializer> {
    Ok(match platform_id {
        "claude-code" => PlatformSerializer::ClaudeCode(ClaudeCodeSerializer::new()),
        "cursor" => PlatformSerializer::Cursor(CursorSerializer::new()),
        "codex" => PlatformSerializer::Codex(CodexSerializer::new()),
        "goose" => PlatformSerializer::Goose(GooseSerializer::new()),
        "opencode" => PlatformSerializer::OpenCode(OpenCodeSerializer::new()),
        "github-copilot" => PlatformSerializer::Copilot(CopilotSerializer::new("github-copilot")?),
        "copilot-cli" => PlatformSerializer::Copilot(CopilotSerializer::new("copilot-cli")?),
        "gemini-cli" => PlatformSerializer::GeminiCli(GeminiCliSerializer::new()),
        "grok-build" => PlatformSerializer::GrokBuild(GrokBuildSerializer::new()),
        "deepseek-harness" => PlatformSerializer::DeepSeekHarness(DeepSeekHarnessSerializer::new()),
        "muse-code" => PlatformSerializer::MuseCode(MuseCodeSerializer::new()),
        "minimax-code" => PlatformSerializer::MiniMaxCode(MiniMaxCodeSerializer::new()),
        "hermes-agent" => PlatformSerializer::HermesAgent(HermesAgentSerializer::new()),
        other => PlatformSerializer::Generic(GenericAgentsSerializer::new(other)?),
    })
}

/// Calls the same method on whichever serializer `$s` holds.
macro_rules! each {
    ($s:expr, $x:ident => $e:expr) => {
        match $s {
            PlatformSerializer::ClaudeCode($x) => $e,
            PlatformSerializer::Cursor($x) => $e,
            PlatformSerializer::Codex($x) => $e,
            PlatformSerializer::Goose($x) => $e,
            PlatformSerializer::OpenCode($x) => $e,
            PlatformSerializer::Copilot($x) => $e,
            PlatformSerializer::GeminiCli($x) => $e,
            PlatformSerializer::GrokBuild($x) => $e,
            PlatformSerializer::DeepSeekHarness($x) => $e,
            PlatformSerializer::MuseCode($x) => $e,
            PlatformSerializer::MiniMaxCode($x) => $e,
            PlatformSerializer::HermesAgent($x) => $e,
            PlatformSerializer::Generic($x) => $e,
        }
    };
}

impl PlatformSerializer {
    /// `scan(projectRoot)`: the resources the harness has under a project folder.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        each!(self, s => s.scan(project_root))
    }

    /// `scanGlobal(homeRoot)` (every serializer here has one).
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        each!(self, s => s.scan_global(home_root))
    }

    /// `serialize(resources, projectRoot, options)`: the files to write, never written here.
    pub fn serialize(
        &self,
        resources: &[Value],
        project_root: &str,
        options: &SerializeOptions,
    ) -> JsResult<Vec<Value>> {
        match self {
            Self::ClaudeCode(s) => s.serialize(resources, project_root, options),
            Self::Cursor(s) => s.serialize(resources, project_root, options),
            Self::Codex(s) => s.serialize(resources, project_root, options),
            Self::Goose(s) => s.serialize(resources, project_root, options),
            Self::OpenCode(s) => s.serialize(resources, project_root, options),
            Self::Copilot(s) => s.serialize(resources, project_root, options),
            Self::GeminiCli(s) => s.serialize(resources, project_root, options),
            Self::GrokBuild(s) => s.serialize(resources, project_root, options),
            Self::DeepSeekHarness(s) => s.serialize(resources, project_root, options),
            Self::MuseCode(s) => s.serialize(resources, project_root, options),
            Self::MiniMaxCode(s) => s.serialize(resources, project_root, options),
            Self::HermesAgent(s) => s.serialize(resources, project_root, options),
            Self::Generic(s) => s.serialize(resources, project_root, options),
        }
    }
}

/// The serializer step of `attachResourceOwnership`: the paths
/// `serialize([resource], rootPath, serializeOptions)` writes for one resource alone. No memo:
/// the original reuses answers only during status reads, and an apply always serializes.
pub struct ResourcePaths<'a> {
    pub serializer: &'a PlatformSerializer,
    pub root_path: &'a str,
    pub options: &'a SerializeOptions<'a>,
}

impl ResourcePathSerializer for ResourcePaths<'_> {
    fn serialized_paths(&self, resource: &Resource) -> Result<Vec<String>, String> {
        let value = serde_json::to_value(resource).map_err(|e| e.to_string())?;
        let files = self.serializer.serialize(
            std::slice::from_ref(&value),
            self.root_path,
            self.options,
        )?;
        files
            .iter()
            .map(|file| match &file["path"] {
                Value::String(path) => Ok(path.clone()),
                other => Err(format!("serialized file path is not a string: {other}")),
            })
            .collect()
    }
}

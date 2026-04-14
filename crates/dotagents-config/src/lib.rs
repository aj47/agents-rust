use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const AGENTS_SETTINGS_JSON: &str = "dotagents-settings.json";
const AGENTS_MCP_JSON: &str = "mcp.json";
const AGENTS_MODELS_JSON: &str = "models.json";
const AGENTS_LAYOUT_JSON: &str = "layouts/ui.json";

const AGENTS_DIR: &str = "agents";
const TASKS_DIR: &str = "tasks";
const SKILLS_DIR: &str = "skills";
const KNOWLEDGE_DIR: &str = "knowledge";

const AGENT_CANONICAL_FILENAME: &str = "agent.md";
const TASK_CANONICAL_FILENAME: &str = "task.md";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerSource {
    Global,
    Workspace,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayeredEntry {
    pub id: String,
    pub kind: String,
    pub source: LayerSource,
    pub frontmatter: BTreeMap<String, String>,
    pub body: String,
    pub relative_path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayeredAgentsData {
    pub merged_config: Value,
    pub has_any_agents_files: bool,
    pub agents: Vec<LayeredEntry>,
    pub tasks: Vec<LayeredEntry>,
    pub skills: Vec<LayeredEntry>,
    pub memories: Vec<LayeredEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontmatterDocument {
    pub frontmatter: BTreeMap<String, String>,
    pub body: String,
}

pub fn parse_frontmatter_document(markdown: &str) -> Option<FrontmatterDocument> {
    let normalized = markdown.replace("\r\n", "\n");
    let mut lines = normalized.split('\n');
    let first = lines.next().unwrap_or("");
    if first.trim() != "---" {
        return None;
    }

    let mut frontmatter_lines = Vec::new();
    let mut body_lines = Vec::new();
    let mut in_frontmatter = true;

    for line in lines {
        if in_frontmatter {
            if line.trim() == "---" {
                in_frontmatter = false;
                continue;
            }
            frontmatter_lines.push(line);
            continue;
        }
        body_lines.push(line);
    }

    if in_frontmatter {
        return None;
    }

    let mut frontmatter = BTreeMap::new();
    for line in frontmatter_lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let Some(idx) = trimmed.find(':') else {
            continue;
        };
        if idx == 0 {
            continue;
        }

        let key = trimmed[..idx].trim();

        let mut value = trimmed[idx + 1..].trim().to_string();
        if ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
            && value.len() >= 2
        {
            value = value[1..value.len() - 1].to_string();
        }

        frontmatter.insert(key.to_string(), value);
    }

    let body = body_lines.join("\n").trim().to_string();
    Some(FrontmatterDocument { frontmatter, body })
}

pub fn parse_frontmatter_or_body(markdown: &str) -> FrontmatterDocument {
    parse_frontmatter_document(markdown).unwrap_or_else(|| FrontmatterDocument {
        frontmatter: BTreeMap::new(),
        body: markdown.trim().to_string(),
    })
}

pub fn load_layered_agents_data(
    global_agents_dir: &Path,
    workspace_agents_dir: Option<&Path>,
) -> std::io::Result<LayeredAgentsData> {
    let global_config = load_agents_layer_config(global_agents_dir);
    let workspace_config = workspace_agents_dir
        .map(load_agents_layer_config)
        .unwrap_or_default();

    let mut merged_config = global_config;
    merge_json_objects(&mut merged_config, workspace_config);

    let global_entries = LayerEntries::load(global_agents_dir, LayerSource::Global);
    let workspace_entries = workspace_agents_dir
        .map(|dir| LayerEntries::load(dir, LayerSource::Workspace))
        .unwrap_or_default();

    let has_any_agents_files = layer_has_any_agents_config(global_agents_dir)
        || workspace_agents_dir
            .map(layer_has_any_agents_config)
            .unwrap_or(false);

    Ok(LayeredAgentsData {
        merged_config: Value::Object(merged_config),
        has_any_agents_files,
        agents: merge_by_id(global_entries.agents, workspace_entries.agents),
        tasks: merge_by_id(global_entries.tasks, workspace_entries.tasks),
        skills: merge_by_id(global_entries.skills, workspace_entries.skills),
        memories: merge_by_id(global_entries.memories, workspace_entries.memories),
    })
}

#[derive(Clone, Debug, Default)]
struct LayerEntries {
    agents: Vec<LayeredEntry>,
    tasks: Vec<LayeredEntry>,
    skills: Vec<LayeredEntry>,
    memories: Vec<LayeredEntry>,
}

impl LayerEntries {
    fn load(agents_dir: &Path, source: LayerSource) -> Self {
        Self {
            agents: load_directory_items(
                &agents_dir.join(AGENTS_DIR),
                AGENT_CANONICAL_FILENAME,
                "agent",
                agents_dir,
                source.clone(),
                |dir_name, _| dir_name.to_string(),
            ),
            tasks: load_directory_items(
                &agents_dir.join(TASKS_DIR),
                TASK_CANONICAL_FILENAME,
                "task",
                agents_dir,
                source.clone(),
                |dir_name, doc| {
                    resolve_id(doc, Some(dir_name), Some("name")).unwrap_or(dir_name.to_string())
                },
            ),
            skills: load_skill_items(agents_dir, source.clone()),
            memories: load_memory_items(agents_dir, source),
        }
    }
}

fn merge_by_id(global: Vec<LayeredEntry>, workspace: Vec<LayeredEntry>) -> Vec<LayeredEntry> {
    let mut merged = BTreeMap::new();
    for entry in global {
        merged.insert(entry.id.clone(), entry);
    }
    for entry in workspace {
        merged.insert(entry.id.clone(), entry);
    }
    merged.into_values().collect()
}

fn merge_json_objects(target: &mut Map<String, Value>, incoming: Map<String, Value>) {
    for (key, value) in incoming {
        target.insert(key, value);
    }
}

fn load_agents_layer_config(agents_dir: &Path) -> Map<String, Value> {
    let mut merged = Map::new();

    let settings = read_json_object_if_exists(&agents_dir.join(AGENTS_SETTINGS_JSON));
    let models = read_json_object_if_exists(&agents_dir.join(AGENTS_MODELS_JSON));
    let mcp = read_json_object_if_exists(&agents_dir.join(AGENTS_MCP_JSON));
    let layout = read_json_object_if_exists(&agents_dir.join(AGENTS_LAYOUT_JSON));

    merge_json_objects(&mut merged, settings);
    merge_json_objects(&mut merged, models);
    merge_json_objects(&mut merged, mcp);
    merge_json_objects(&mut merged, layout);

    merged
}

fn read_json_object_if_exists(path: &Path) -> Map<String, Value> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Map::new();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return Map::new();
    };

    match parsed {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn layer_has_any_agents_config(agents_dir: &Path) -> bool {
    [
        AGENTS_SETTINGS_JSON,
        AGENTS_MCP_JSON,
        AGENTS_MODELS_JSON,
        AGENTS_LAYOUT_JSON,
    ]
    .iter()
    .any(|relative| agents_dir.join(relative).exists())
}

fn read_dir_entries_sorted(dir: &Path) -> Vec<fs::DirEntry> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    for entry in read_dir.flatten() {
        entries.push(entry);
    }

    entries.sort_by_key(|entry| entry.file_name());
    entries
}

fn load_directory_items(
    parent_dir: &Path,
    canonical_filename: &str,
    kind: &str,
    agents_dir: &Path,
    source: LayerSource,
    id_resolver: impl Fn(&str, &FrontmatterDocument) -> String,
) -> Vec<LayeredEntry> {
    let mut items = Vec::new();

    for entry in read_dir_entries_sorted(parent_dir) {
        let file_name = entry.file_name();
        let dir_name = file_name.to_string_lossy();
        if dir_name.starts_with('.') {
            continue;
        }

        let dir_path = entry.path();
        if !dir_path.is_dir() {
            continue;
        }

        let file_path = dir_path.join(canonical_filename);
        let Ok(raw) = fs::read_to_string(&file_path) else {
            continue;
        };

        let doc = parse_frontmatter_or_body(&raw);
        let id = id_resolver(&dir_name, &doc);

        items.push(LayeredEntry {
            id,
            kind: kind.to_string(),
            source: source.clone(),
            frontmatter: doc.frontmatter,
            body: doc.body,
            relative_path: to_relative_path(agents_dir, &file_path),
        });
    }

    items
}

fn load_skill_items(agents_dir: &Path, source: LayerSource) -> Vec<LayeredEntry> {
    let skills_dir = agents_dir.join(SKILLS_DIR);
    let mut files = Vec::new();
    collect_skill_files(&skills_dir, &mut files);

    let mut by_id = BTreeMap::new();
    for file_path in files {
        let Ok(raw) = fs::read_to_string(&file_path) else {
            continue;
        };
        let doc = parse_frontmatter_or_body(&raw);
        let rel_dir = file_path
            .parent()
            .and_then(|parent| parent.strip_prefix(&skills_dir).ok())
            .map(path_to_unix)
            .unwrap_or_default();
        let fallback_id = if rel_dir.is_empty() {
            None
        } else {
            Some(rel_dir)
        };

        let Some(id) = resolve_id(&doc, fallback_id.as_deref(), Some("name")) else {
            continue;
        };

        by_id.insert(
            id.clone(),
            LayeredEntry {
                id,
                kind: "skill".to_string(),
                source: source.clone(),
                frontmatter: doc.frontmatter,
                body: doc.body,
                relative_path: to_relative_path(agents_dir, &file_path),
            },
        );
    }

    by_id.into_values().collect()
}

fn collect_skill_files(root: &Path, output: &mut Vec<PathBuf>) {
    for entry in read_dir_entries_sorted(root) {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }

        let path = entry.path();
        if path.is_dir() {
            collect_skill_files(&path, output);
            continue;
        }

        if name == "skill.md" || name == "SKILL.md" {
            output.push(path);
        }
    }
}

fn load_memory_items(agents_dir: &Path, source: LayerSource) -> Vec<LayeredEntry> {
    let knowledge_dir = agents_dir.join(KNOWLEDGE_DIR);
    let mut files = Vec::new();
    collect_memory_files(&knowledge_dir, &mut files);

    let mut by_id = BTreeMap::new();
    for file_path in files {
        let Ok(raw) = fs::read_to_string(&file_path) else {
            continue;
        };
        let doc = parse_frontmatter_or_body(&raw);
        let fallback = file_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string());
        let id = resolve_id(&doc, fallback.as_deref(), Some("title"))
            .or(fallback)
            .unwrap_or_default();

        by_id.insert(
            id.clone(),
            LayeredEntry {
                id,
                kind: "memory".to_string(),
                source: source.clone(),
                frontmatter: doc.frontmatter,
                body: doc.body,
                relative_path: to_relative_path(agents_dir, &file_path),
            },
        );
    }

    by_id.into_values().collect()
}

fn collect_memory_files(root: &Path, output: &mut Vec<PathBuf>) {
    for entry in read_dir_entries_sorted(root) {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }

        let path = entry.path();
        if path.is_dir() {
            collect_memory_files(&path, output);
            continue;
        }

        let is_markdown = path
            .extension()
            .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("md"))
            .unwrap_or(false);
        if !is_markdown {
            continue;
        }

        let file_stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_default();
        let parent_name = path
            .parent()
            .and_then(|parent| parent.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();

        if file_stem == parent_name {
            output.push(path);
        }
    }
}

fn resolve_id(
    doc: &FrontmatterDocument,
    fallback_from_path: Option<&str>,
    fallback_frontmatter_key: Option<&str>,
) -> Option<String> {
    if let Some(id) = doc.frontmatter.get("id") {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    if let Some(path_id) = fallback_from_path {
        let trimmed = path_id.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    fallback_frontmatter_key
        .and_then(|key| doc.frontmatter.get(key))
        .map(|value| value.trim())
        .filter(|trimmed| !trimmed.is_empty())
        .map(ToString::to_string)
}

fn path_to_unix(path: &Path) -> String {
    path.components()
        .filter_map(|component| component.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

fn to_relative_path(base_dir: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(base_dir).unwrap_or(path);
    path_to_unix(relative)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn write_text(path: &Path, content: &str) {
        let parent = path.parent().expect("path should have a parent");
        fs::create_dir_all(parent).expect("parent directory should exist");
        fs::write(path, content).expect("file should be written");
    }

    fn fixture_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/parity/agents-layering")
    }

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("valid system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}-{nanos}"));
        fs::create_dir_all(&dir).expect("temp dir should be created");
        dir
    }

    #[test]
    fn parses_simple_frontmatter() {
        let md =
            "---\nname: Test\ndescription: hello world\nenabled: true\n---\n\nBody text\nLine 2\n";
        let parsed = parse_frontmatter_document(md).expect("expected frontmatter");
        assert_eq!(
            parsed.frontmatter.get("name").map(String::as_str),
            Some("Test")
        );
        assert_eq!(
            parsed.frontmatter.get("description").map(String::as_str),
            Some("hello world")
        );
        assert_eq!(
            parsed.frontmatter.get("enabled").map(String::as_str),
            Some("true")
        );
        assert_eq!(parsed.body, "Body text\nLine 2");
    }

    #[test]
    fn frontmatter_supports_comments_and_quotes() {
        let parsed = parse_frontmatter_document(
            "---\n# ignored\nname: \"Quoted\"\nlabel: 'Single'\n:missing\nno_colon\n---\n\nBody\n",
        )
        .expect("expected frontmatter");

        assert_eq!(
            parsed.frontmatter.get("name").map(String::as_str),
            Some("Quoted")
        );
        assert_eq!(
            parsed.frontmatter.get("label").map(String::as_str),
            Some("Single")
        );
        assert_eq!(parsed.frontmatter.get("missing"), None);
        assert_eq!(parsed.frontmatter.get("no_colon"), None);
        assert_eq!(parsed.body, "Body");
    }

    #[test]
    fn parses_crlf_frontmatter() {
        let parsed = parse_frontmatter_document("---\r\nname: X\r\n---\r\nHello\r\n")
            .expect("expected frontmatter");
        assert_eq!(
            parsed.frontmatter.get("name").map(String::as_str),
            Some("X")
        );
        assert_eq!(parsed.body, "Hello");
    }

    #[test]
    fn parse_frontmatter_or_body_falls_back_to_trimmed_body() {
        let parsed = parse_frontmatter_or_body("  hello world  \n");
        assert!(parsed.frontmatter.is_empty());
        assert_eq!(parsed.body, "hello world");
    }

    #[test]
    fn parse_frontmatter_document_requires_closing_delimiter() {
        assert!(parse_frontmatter_document("").is_none());
        assert!(parse_frontmatter_document("---\nname: bad").is_none());
        assert!(parse_frontmatter_document("name: bad\n---").is_none());
    }

    #[test]
    fn loads_layered_fixture() {
        let root = fixture_root();
        let result = load_layered_agents_data(
            &root.join("global/.agents"),
            Some(root.join("workspace/.agents").as_path()),
        )
        .expect("fixture should load");

        let expected_path = root.join("expected/merged.json");
        let expected: LayeredAgentsData =
            serde_json::from_slice(&fs::read(expected_path).expect("expected fixture file"))
                .expect("valid expected fixture json");

        assert_eq!(result, expected);
        assert_eq!(
            result.merged_config,
            json!({
                "mcpMaxIterations": 12,
                "mcpServers": { "github": { "args": ["workspace"] } },
                "modelPreset": {
                    "id": "global-default",
                    "temperature": 0.2
                },
                "nestedConfig": { "source": "workspace" },
                "openaiApiKey": "global-key",
                "panelPosition": "bottom-left",
                "textInputEnabled": true,
                "themePreference": "solarized",
                "winsFromSettings": "global-mcp",
                "workspaceOnlyMcp": true,
                "workspaceOnlySetting": "enabled"
            })
        );
    }

    #[test]
    fn loads_global_only_when_workspace_missing() {
        let root = fixture_root();
        let result = load_layered_agents_data(&root.join("global/.agents"), None)
            .expect("global-only load should succeed");

        assert_eq!(result.agents.len(), 2);
        assert_eq!(result.tasks.len(), 2);
        assert_eq!(result.skills.len(), 2);
        assert_eq!(result.memories.len(), 1);
        assert_eq!(
            result.merged_config["nestedConfig"],
            json!({
                "source": "global",
                "keepMe": true
            })
        );
        assert!(result.has_any_agents_files);
    }

    #[test]
    fn missing_or_invalid_config_files_fall_back_to_empty() {
        let temp = unique_temp_dir("dotagents-config-empty");
        let agents_dir = temp.join(".agents");
        fs::create_dir_all(agents_dir.join("layouts")).expect("layouts dir should exist");
        fs::write(agents_dir.join(AGENTS_SETTINGS_JSON), "[]").expect("write settings");
        fs::write(agents_dir.join(AGENTS_MCP_JSON), "{ invalid json").expect("write mcp");

        let result = load_layered_agents_data(&agents_dir, None)
            .expect("loading with invalid files should still succeed");

        assert_eq!(result.merged_config, json!({}));
        assert!(result.has_any_agents_files);
        assert!(result.agents.is_empty());
        assert!(result.tasks.is_empty());
        assert!(result.skills.is_empty());
        assert!(result.memories.is_empty());
    }

    #[test]
    fn missing_layers_report_no_agents_files() {
        let temp = unique_temp_dir("dotagents-config-none");
        let result = load_layered_agents_data(&temp.join(".agents"), None)
            .expect("missing layers should not fail");

        assert_eq!(result.merged_config, json!({}));
        assert!(!result.has_any_agents_files);
    }

    #[test]
    fn skips_hidden_and_noncanonical_items() {
        let temp = unique_temp_dir("dotagents-config-skips");
        let agents_dir = temp.join(".agents");

        write_text(
            &agents_dir.join("agents/visible/agent.md"),
            "---\nkind: agent\nid: visible\n---\n\nvisible\n",
        );
        write_text(
            &agents_dir.join("agents/.hidden/agent.md"),
            "---\nkind: agent\nid: hidden\n---\n\nhidden\n",
        );
        fs::create_dir_all(agents_dir.join("agents/missing")).expect("missing dir exists");
        write_text(&agents_dir.join("agents/not-a-dir"), "plain file");

        write_text(
            &agents_dir.join("skills/valid/skill.md"),
            "---\nkind: skill\nid: valid\n---\n\nok\n",
        );
        write_text(
            &agents_dir.join("skills/skill.md"),
            "---\nkind: skill\n---\n\n",
        );
        write_text(
            &agents_dir.join("skills/.hidden/skill.md"),
            "---\nkind: skill\nid: hidden-skill\n---\n\nhidden\n",
        );
        write_text(&agents_dir.join("skills/readme.txt"), "not a skill");

        write_text(
            &agents_dir.join("knowledge/valid/valid.md"),
            "---\nkind: note\ntitle: valid\n---\n\nmemory\n",
        );
        write_text(
            &agents_dir.join("knowledge/mismatch/other.md"),
            "---\nkind: note\ntitle: mismatch\n---\n\nmismatch\n",
        );
        write_text(
            &agents_dir.join("knowledge/.hidden/hidden/hidden.md"),
            "---\nkind: note\ntitle: hidden\n---\n\nhidden\n",
        );
        write_text(
            &agents_dir.join("knowledge/plain/plain.txt"),
            "not markdown",
        );

        let result = load_layered_agents_data(&agents_dir, None)
            .expect("skipping invalid entries should succeed");

        assert_eq!(result.agents.len(), 1);
        assert_eq!(result.agents[0].id, "visible");
        assert_eq!(result.skills.len(), 1);
        assert_eq!(result.skills[0].id, "valid");
        assert_eq!(result.memories.len(), 1);
        assert_eq!(result.memories[0].id, "valid");
    }

    #[test]
    fn resolve_id_prefers_id_then_path_then_frontmatter() {
        let mut fm = BTreeMap::new();
        fm.insert("id".to_string(), "chosen-id".to_string());
        fm.insert("name".to_string(), "fallback-name".to_string());
        let doc = FrontmatterDocument {
            frontmatter: fm,
            body: String::new(),
        };
        assert_eq!(
            resolve_id(&doc, Some("path-id"), Some("name")),
            Some("chosen-id".to_string())
        );

        let mut fm = BTreeMap::new();
        fm.insert("id".to_string(), "   ".to_string());
        fm.insert("name".to_string(), "fallback-name".to_string());
        let doc = FrontmatterDocument {
            frontmatter: fm,
            body: String::new(),
        };
        assert_eq!(
            resolve_id(&doc, Some("path-id"), Some("name")),
            Some("path-id".to_string())
        );
        assert_eq!(
            resolve_id(&doc, Some("   "), Some("name")),
            Some("fallback-name".to_string())
        );
        assert_eq!(resolve_id(&doc, Some("   "), Some("missing")), None);

        let mut fm = BTreeMap::new();
        fm.insert("name".to_string(), "   ".to_string());
        let doc = FrontmatterDocument {
            frontmatter: fm,
            body: String::new(),
        };
        assert_eq!(resolve_id(&doc, None, Some("name")), None);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_skill_and_memory_files_are_skipped() {
        use std::os::unix::fs::PermissionsExt;

        let temp = unique_temp_dir("dotagents-config-perms");
        let agents_dir = temp.join(".agents");

        write_text(
            &agents_dir.join("skills/readable/skill.md"),
            "---\nkind: skill\nid: readable\n---\n\nok\n",
        );
        write_text(
            &agents_dir.join("skills/unreadable/skill.md"),
            "---\nkind: skill\nid: unreadable\n---\n\nnope\n",
        );
        write_text(
            &agents_dir.join("knowledge/readable/readable.md"),
            "---\nkind: note\nid: readable\n---\n\nok\n",
        );
        write_text(
            &agents_dir.join("knowledge/unreadable/unreadable.md"),
            "---\nkind: note\nid: unreadable\n---\n\nnope\n",
        );

        fs::set_permissions(
            agents_dir.join("skills/unreadable/skill.md"),
            fs::Permissions::from_mode(0o000),
        )
        .expect("skill permission should be set");
        fs::set_permissions(
            agents_dir.join("knowledge/unreadable/unreadable.md"),
            fs::Permissions::from_mode(0o000),
        )
        .expect("memory permission should be set");

        let result = load_layered_agents_data(&agents_dir, None)
            .expect("unreadable files should be skipped safely");

        assert_eq!(result.skills.len(), 1);
        assert_eq!(result.skills[0].id, "readable");
        assert_eq!(result.memories.len(), 1);
        assert_eq!(result.memories[0].id, "readable");
    }
}

//! Step 9.5 — pure-Rust WASM plugin runtime (wasmi).
//!
//! Plugins are `.wasm` files in `plugins/` next to schema.yaml.
//! On every document posting, after the Rhai script and before any
//! row is written, each plugin runs in its own sandboxed instance:
//! the module declares NO imports, so it cannot reach the host, the
//! network or the filesystem, and every call has a fuel limit (an
//! infinite loop just runs out of fuel instead of hanging the server).
//!
//! ABI (see plugins-src/ for two example plugins written in Rust):
//!   memory — the module's exported linear memory.
//!   alloc(size: i32) -> i32 — bump-allocate `size` bytes, return
//!     the offset.
//!   run(ptr: i32, len: i32) -> i32 — the input JSON sits at
//!     [ptr, ptr+len); the plugin writes the output JSON at the same
//!     ptr and returns its length (negative = host-level failure).
//!     The output must fit in the input buffer (it always does: the
//!     input is a whole document, the output is one short verdict).
//!
//! The input is {"document": {...}, "movements": [...], "total": N}
//! (total = the sum of line quantity*price, exact Decimal). The
//! output must be {"ok": true} (optionally with a "note" string the
//! engine reports in the post summary) or
//! {"ok": false, "error": "..."}. A failing plugin fails the whole
//! posting (400) and the transaction rolls back — nothing was written
//! yet, because plugins run before the movements are inserted.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value as JsonValue;

use crate::error::ApiError;

/// Fuel per plugin call: 10M wasmi fuel units. A plugin doing real
/// work uses thousands; an infinite loop burns this in well under a
/// second and is stopped with a fuel error instead of hanging.
const PLUGIN_FUEL: u64 = 10_000_000;

/// One loaded plugin: its name (the file stem) and its compiled module.
/// The wasmi Engine is shared (one per server); each call gets a
/// fresh Store + Instance, so plugins cannot share state with each
/// other or with the host.
pub struct Plugin {
    pub name: String,
    module: wasmi::Module,
}

pub struct PluginSet {
    engine: wasmi::Engine,
    plugins: Vec<Plugin>,
}

impl PluginSet {
    /// Load every *.wasm in `plugins_dir` (sorted by filename).
    /// A directory that does not exist means "no plugins". A file
    /// that fails to compile fails startup loudly — a broken plugin
    /// must never silently not run.
    pub fn load(plugins_dir: &Path) -> anyhow::Result<Arc<PluginSet>> {
        let mut config = wasmi::Config::default();
        config.consume_fuel(true);
        let engine = wasmi::Engine::new(&config);
        let mut plugins = vec![];
        if plugins_dir.is_dir() {
            let mut files: Vec<PathBuf> = std::fs::read_dir(plugins_dir)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().map(|e| e == "wasm").unwrap_or(false))
                .collect();
            files.sort();
            for path in files {
                let bytes = std::fs::read(&path)?;
                let module = wasmi::Module::new(&engine, &bytes[..]).map_err(|e| {
                    anyhow::anyhow!("plugin '{}' failed to compile: {}", path.display(), e)
                })?;
                let name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                tracing::info!("WASM plugin loaded: {}", path.display());
                plugins.push(Plugin { name, module });
            }
        }
        Ok(Arc::new(PluginSet { engine, plugins }))
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    pub fn count(&self) -> usize {
        self.plugins.len()
    }

    /// Run every plugin with the posting input, in filename order.
    /// Returns the collected notes ("name: note"). The first plugin
    /// that rejects the posting aborts the whole run with a 400.
    pub fn run_all(&self, input: &JsonValue) -> Result<Vec<String>, ApiError> {
        let input_text = input.to_string();
        let mut notes = vec![];
        for plugin in &self.plugins {
            let out = self.run_one(plugin, &input_text)?;
            if let Some(note) = out.get("note").and_then(|v| v.as_str()) {
                notes.push(format!("{}: {}", plugin.name, note));
            }
            if out.get("ok").and_then(|v| v.as_bool()) != Some(true) {
                let err = out
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("plugin rejected the posting");
                return Err(ApiError::bad_request(format!(
                    "plugin '{}' rejected the posting: {}",
                    plugin.name, err
                )));
            }
        }
        Ok(notes)
    }

    fn run_one(&self, plugin: &Plugin, input: &str) -> Result<JsonValue, ApiError> {
        let mut store = wasmi::Store::new(&self.engine, ());
        store
            .set_fuel(PLUGIN_FUEL)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let linker = wasmi::Linker::new(&self.engine);
        let instance = linker
            .instantiate_and_start(&mut store, &plugin.module)
            .map_err(|e| {
                ApiError::internal(format!(
                    "plugin '{}' failed to start: {}",
                    plugin.name, e
                ))
            })?;
        let memory = instance.get_memory(&store, "memory").ok_or_else(|| {
            ApiError::internal(format!("plugin '{}' does not export memory", plugin.name))
        })?;
        let alloc = instance
            .get_typed_func::<(i32,), i32>(&store, "alloc")
            .map_err(|e| {
                ApiError::internal(format!("plugin '{}' has no alloc(): {}", plugin.name, e))
            })?;
        let run = instance
            .get_typed_func::<(i32, i32), i32>(&store, "run")
            .map_err(|e| {
                ApiError::internal(format!("plugin '{}' has no run(): {}", plugin.name, e))
            })?;
        let ptr = alloc
            .call(&mut store, (input.len() as i32,))
            .map_err(|e| {
                ApiError::internal(format!("plugin '{}' alloc() failed: {}", plugin.name, e))
            })?;
        memory
            .write(&mut store, ptr as usize, input.as_bytes())
            .map_err(|e| {
                ApiError::internal(format!("plugin '{}' memory write failed: {}", plugin.name, e))
            })?;
        let out_len = run
            .call(&mut store, (ptr, input.len() as i32))
            .map_err(|e| {
                // A trap — including running out of fuel — fails the
                // posting with the plugin's own error message.
                ApiError::bad_request(format!("plugin '{}' failed: {}", plugin.name, e))
            })?;
        if out_len < 0 {
            return Err(ApiError::bad_request(format!(
                "plugin '{}' returned an error code",
                plugin.name
            )));
        }
        if out_len as usize > input.len() {
            return Err(ApiError::internal(format!(
                "plugin '{}' wrote {} bytes, more than the {} input bytes",
                plugin.name,
                out_len,
                input.len()
            )));
        }
        let mut buf = vec![0u8; out_len as usize];
        memory
            .read(&store, ptr as usize, &mut buf)
            .map_err(|e| {
                ApiError::internal(format!("plugin '{}' memory read failed: {}", plugin.name, e))
            })?;
        let text = String::from_utf8(buf).map_err(|_| {
            ApiError::bad_request(format!("plugin '{}' returned non-UTF8 output", plugin.name))
        })?;
        serde_json::from_str(&text).map_err(|_| {
            ApiError::bad_request(format!(
                "plugin '{}' returned invalid JSON: {}",
                plugin.name, text
            ))
        })
    }
}

// ---------------------------------------------------------------------------
// Block 4 (v1.0) — plugin manifest standard + `plugin` CLI install helpers.
//
// A plugin is distributed as a directory with a manifest (`plugin.toml`,
// see docs/plugin-manifest.md) next to the `.wasm` file. The install
// command validates the manifest, verifies the .wasm compiles under
// wasmi (in a scratch directory, before anything is copied), then
// installs into `plugins/<name>/` next to the schema file.
//
// The install layout is `plugins/<name>/plugin.toml` +
// `plugins/<name>/<name>.wasm`. The startup loader (`PluginSet::load`
// above) only scans top-level `*.wasm` files, so install ALSO writes a
// loader-compatibility copy at `plugins/<name>.wasm` — that is the file
// the server actually loads. `list` hides the copy (it has a matching
// manifest directory) and `uninstall` removes both. When the loader
// learns to scan subdirectories, the copy can go away; the manifest
// layout is already the canonical one.
//
// No new dependencies: there is no `toml` or `semver` crate in
// Cargo.lock, so the manifest parser below is a strict TOML subset
// (`key = "string"` / `key = ["a", "b"]` lines only) and the version
// check is a hand-rolled semver validator. A `.zip` URL install is
// NOT supported for the same reason (no `zip` crate in Cargo.lock) —
// unpack the archive by hand and install the directory instead.

/// The only plugin engine this binary understands. A manifest naming
/// any other engine is rejected — a future ABI version must not be
/// silently loaded by an old binary.
pub const PLUGIN_ENGINE: &str = "meta-erp-plugin-v1";

/// Largest plugin download the install command accepts (64 MiB).
const MAX_PLUGIN_DOWNLOAD_BYTES: usize = 64 * 1024 * 1024;

/// A parsed + validated `plugin.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginManifest {
    /// `[a-z0-9-]`, 1..=64 chars, never starts/ends with `-`.
    pub name: String,
    /// Semver `MAJOR.MINOR.PATCH`, optional `-prerelease` / `+build`.
    pub version: String,
    /// Free text (may be empty).
    pub description: String,
    /// Free text (may be empty).
    pub author: String,
    /// The `.wasm` filename; must be exactly `<name>.wasm`.
    pub entrypoint: String,
    /// Must be `meta-erp-plugin-v1`.
    pub engine: String,
    /// Currently always empty: the ABI has no host imports, so no
    /// permission can ever be granted. Any entry is rejected.
    pub permissions: Vec<String>,
    /// Currently only `"post"` is valid (run on document posting).
    pub hooks: Vec<String>,
}

impl PluginManifest {
    /// A manifest generated for a bare `.wasm` file (no `plugin.toml`
    /// shipped with it): the caller supplies name + version.
    pub fn generated(name: &str, version: &str) -> PluginManifest {
        PluginManifest {
            name: name.to_string(),
            version: version.to_string(),
            description: String::new(),
            author: String::new(),
            entrypoint: format!("{name}.wasm"),
            engine: PLUGIN_ENGINE.to_string(),
            permissions: vec![],
            hooks: vec!["post".to_string()],
        }
    }
}

/// The `plugins/` directory for a schema file: `plugins/` next to the
/// schema, or `plugins/` in the working directory when the schema
/// path has no parent. This is the SAME resolution the server uses
/// at startup (see main.rs) — there is exactly one definition of it.
/// Callers of `PluginSet::load` and the install command both go
/// through here, so the two can never drift apart.
pub fn plugins_dir_for_schema(schema_path: &str) -> PathBuf {
    std::path::Path::new(schema_path)
        .parent()
        .map(|p| p.join("plugins"))
        .unwrap_or_else(|| PathBuf::from("plugins"))
}

/// Validate a plugin name: `[a-z0-9-]`, 1..=64 chars, never starting
/// or ending with `-`. (Also keeps the name safe as a directory name:
/// no `/`, no `..`, no uppercase, no spaces.)
pub fn validate_plugin_name(name: &str) -> anyhow::Result<()> {
    if name.is_empty() || name.len() > 64 {
        anyhow::bail!("plugin name must be 1-64 characters long, got '{}'", name);
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        anyhow::bail!(
            "invalid plugin name '{}': only lowercase letters, digits and '-' are allowed",
            name
        );
    }
    if name.starts_with('-') || name.ends_with('-') {
        anyhow::bail!(
            "invalid plugin name '{}': must not start or end with '-'",
            name
        );
    }
    Ok(())
}

/// Validate a semver version: `MAJOR.MINOR.PATCH` (numeric, no leading
/// zeros), with an optional `-prerelease` and/or `+build` suffix
/// (dot-separated `[0-9A-Za-z-]` identifiers, numeric prerelease parts
/// without leading zeros).
pub fn validate_semver(version: &str) -> anyhow::Result<()> {
    let fail = || anyhow::anyhow!("invalid version '{}': expected semver MAJOR.MINOR.PATCH, e.g. '1.2.3'", version);
    let (core_and_pre, build) = match version.split_once('+') {
        Some((a, b)) => (a, Some(b)),
        None => (version, None),
    };
    if let Some(b) = build {
        if b.is_empty()
            || !b
                .split('.')
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        {
            return Err(fail());
        }
    }
    let (core, pre) = match core_and_pre.split_once('-') {
        Some((a, b)) => (a, Some(b)),
        None => (core_and_pre, None),
    };
    if let Some(p) = pre {
        if p.is_empty()
            || !p.split('.').all(|part| {
                !part.is_empty()
                    && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                    && !(part.chars().all(|c| c.is_ascii_digit())
                        && part.len() > 1
                        && part.starts_with('0'))
            })
        {
            return Err(fail());
        }
    }
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts.iter().any(|p| {
            p.is_empty()
                || !p.chars().all(|c| c.is_ascii_digit())
                || (p.len() > 1 && p.starts_with('0'))
        })
    {
        return Err(fail());
    }
    Ok(())
}

/// Full semantic validation of a parsed manifest (also called by
/// `parse_manifest`, so a manifest is never valid-but-unusable).
pub fn validate_manifest(m: &PluginManifest) -> anyhow::Result<()> {
    validate_plugin_name(&m.name)?;
    validate_semver(&m.version)?;
    if m.engine != PLUGIN_ENGINE {
        anyhow::bail!(
            "unsupported engine '{}' in plugin '{}': this binary only runs '{}'",
            m.engine,
            m.name,
            PLUGIN_ENGINE
        );
    }
    if m.entrypoint != format!("{}.wasm", m.name) {
        anyhow::bail!(
            "invalid entrypoint '{}' in plugin '{}': entrypoint must be '<name>.wasm'",
            m.entrypoint,
            m.name
        );
    }
    if !m.permissions.is_empty() {
        anyhow::bail!(
            "plugin '{}' requests permissions {:?}, but no permissions are granted: \
             the plugin ABI has no host imports, so use permissions = [] (or omit it)",
            m.name,
            m.permissions
        );
    }
    for hook in &m.hooks {
        if hook != "post" {
            anyhow::bail!(
                "invalid hook '{}' in plugin '{}': the only supported hook is \"post\"",
                hook,
                m.name
            );
        }
    }
    Ok(())
}

// --- Minimal TOML-subset parsing (no `toml` crate in Cargo.lock) ---

#[derive(Debug, Clone, PartialEq, Eq)]
enum TomlValue {
    Str(String),
    List(Vec<String>),
}

/// Strip a `#` comment that sits outside any quoted string.
fn strip_toml_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
        } else if c == '#' {
            return line[..i].trim_end();
        }
    }
    line
}

/// Parse one TOML basic string starting at `s[0] == '"'`; returns the
/// value and the byte offset just past the closing quote.
fn parse_toml_string(s: &str) -> anyhow::Result<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'"') {
        anyhow::bail!("expected a quoted string");
    }
    let mut out = String::new();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Ok((out, i + 1)),
            b'\\' => {
                i += 1;
                let esc = *bytes.get(i).ok_or_else(|| {
                    anyhow::anyhow!("unterminated escape in string")
                })?;
                match esc {
                    b'\\' => out.push('\\'),
                    b'"' => out.push('"'),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    _ => anyhow::bail!("unsupported escape '\\{}' in string", esc as char),
                }
                i += 1;
            }
            b'\n' => anyhow::bail!("unterminated string (newline inside quotes)"),
            _ => {
                // Copy one UTF-8 char.
                let ch_len = utf8_len(bytes[i]);
                let end = (i + ch_len).min(bytes.len());
                out.push_str(
                    std::str::from_utf8(&bytes[i..end])
                        .map_err(|_| anyhow::anyhow!("invalid UTF-8 in string"))?,
                );
                i = end;
            }
        }
    }
    anyhow::bail!("unterminated string (missing closing quote)")
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

fn parse_toml_value(text: &str) -> anyhow::Result<TomlValue> {
    let text = text.trim();
    if text.starts_with('"') {
        let (v, used) = parse_toml_string(text)?;
        if !text[used..].trim().is_empty() {
            anyhow::bail!("unexpected trailing characters after string value");
        }
        Ok(TomlValue::Str(v))
    } else if text.starts_with('[') {
        if !text.ends_with(']') {
            anyhow::bail!("unterminated array value (missing ']')");
        }
        let inner = &text[1..text.len() - 1];
        let mut items = vec![];
        let mut rest = inner.trim();
        while !rest.is_empty() {
            if !rest.starts_with('"') {
                anyhow::bail!("array values must be quoted strings, got '{}'", rest);
            }
            let (v, used) = parse_toml_string(rest)?;
            items.push(v);
            rest = rest[used..].trim_start();
            if rest.is_empty() {
                break;
            }
            if !rest.starts_with(',') {
                anyhow::bail!("expected ',' between array items, got '{}'", rest);
            }
            rest = rest[1..].trim_start();
        }
        Ok(TomlValue::List(items))
    } else {
        anyhow::bail!(
            "unsupported value '{}': manifest values must be a quoted string or an array of quoted strings",
            text
        )
    }
}

/// Escape a string for writing back as a TOML basic string.
fn toml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// Parse + validate a `plugin.toml` document. Unknown keys, duplicate
/// keys, missing required fields and any semantic violation are all
/// hard errors naming the problem — a bad manifest is never installed.
pub fn parse_manifest(text: &str) -> anyhow::Result<PluginManifest> {
    let mut fields: std::collections::HashMap<String, TomlValue> =
        std::collections::HashMap::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = strip_toml_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(|| {
            anyhow::anyhow!(
                "plugin.toml line {}: expected 'key = value', got '{}'",
                lineno + 1,
                line
            )
        })?;
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            anyhow::bail!(
                "plugin.toml line {}: invalid key '{}' (use bare words like 'name')",
                lineno + 1,
                key
            );
        }
        if fields.contains_key(key) {
            anyhow::bail!(
                "plugin.toml line {}: duplicate key '{}'",
                lineno + 1,
                key
            );
        }
        let value = parse_toml_value(value).map_err(|e| {
            anyhow::anyhow!("plugin.toml line {}: {}", lineno + 1, e)
        })?;
        fields.insert(key.to_string(), value);
    }
    for key in fields.keys() {
        match key.as_str() {
            "name" | "version" | "description" | "author" | "entrypoint" | "engine"
            | "permissions" | "hooks" => {}
            other => {
                anyhow::bail!(
                    "plugin.toml: unknown key '{}' (known keys: name, version, description, author, entrypoint, engine, permissions, hooks)",
                    other
                );
            }
        }
    }
    let req_str = |key: &str| -> anyhow::Result<String> {
        match fields.get(key) {
            Some(TomlValue::Str(s)) => Ok(s.clone()),
            Some(TomlValue::List(_)) => {
                anyhow::bail!("plugin.toml: '{}' must be a string, not an array", key)
            }
            None => anyhow::bail!("plugin.toml: missing required field '{}'", key),
        }
    };
    let opt_str = |key: &str| -> anyhow::Result<String> {
        match fields.get(key) {
            Some(TomlValue::Str(s)) => Ok(s.clone()),
            Some(TomlValue::List(_)) => {
                anyhow::bail!("plugin.toml: '{}' must be a string, not an array", key)
            }
            None => Ok(String::new()),
        }
    };
    let opt_list = |key: &str| -> anyhow::Result<Vec<String>> {
        match fields.get(key) {
            Some(TomlValue::List(v)) => Ok(v.clone()),
            Some(TomlValue::Str(_)) => {
                anyhow::bail!("plugin.toml: '{}' must be an array of strings", key)
            }
            None => Ok(vec![]),
        }
    };
    let manifest = PluginManifest {
        name: req_str("name")?,
        version: req_str("version")?,
        description: opt_str("description")?,
        author: opt_str("author")?,
        entrypoint: req_str("entrypoint")?,
        engine: req_str("engine")?,
        permissions: opt_list("permissions")?,
        hooks: {
            let h = opt_list("hooks")?;
            if h.is_empty() {
                vec!["post".to_string()]
            } else {
                let mut seen = vec![];
                for hook in h {
                    if !seen.contains(&hook) {
                        seen.push(hook);
                    }
                }
                seen
            }
        },
    };
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// Serialize a manifest back to canonical `plugin.toml` text (what
/// the install command writes into `plugins/<name>/plugin.toml`).
pub fn manifest_to_toml(m: &PluginManifest) -> String {
    let list = |items: &[String]| -> String {
        if items.is_empty() {
            "[]".to_string()
        } else {
            let inner: Vec<String> = items
                .iter()
                .map(|s| format!("\"{}\"", toml_escape(s)))
                .collect();
            format!("[{}]", inner.join(", "))
        }
    };
    format!(
        "# meta-erp plugin manifest (engine {engine})\n\
         # See docs/plugin-manifest.md for the format.\n\
         name = \"{name}\"\n\
         version = \"{version}\"\n\
         description = \"{description}\"\n\
         author = \"{author}\"\n\
         entrypoint = \"{entrypoint}\"\n\
         engine = \"{engine}\"\n\
         permissions = {permissions}\n\
         hooks = {hooks}\n",
        engine = toml_escape(&m.engine),
        name = toml_escape(&m.name),
        version = toml_escape(&m.version),
        description = toml_escape(&m.description),
        author = toml_escape(&m.author),
        entrypoint = toml_escape(&m.entrypoint),
        permissions = list(&m.permissions),
        hooks = list(&m.hooks),
    )
}

// --- Install / list / uninstall ---

/// Options for `install_plugin`. `--name` / `--version` are only for
/// a bare `.wasm` source (file or URL); a directory source carries
/// its own manifest and rejects them.
#[derive(Debug, Default)]
pub struct InstallOptions {
    pub name: Option<String>,
    pub version: Option<String>,
    pub force: bool,
}

/// What `install_plugin` installed, for the human-readable summary.
#[derive(Debug)]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    /// `plugins/<name>/` — the canonical install directory.
    pub dir: PathBuf,
    /// `plugins/<name>/<name>.wasm`.
    pub wasm_path: PathBuf,
}

fn unique_temp_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "meta-erp-{}-{}-{}-{}",
        tag,
        std::process::id(),
        nanos,
        n
    ))
}

/// Verify a `.wasm` compiles under wasmi by loading it through the
/// real loader (`PluginSet::load`) in a scratch directory. A plugin
/// that fails to compile is rejected before anything is copied.
/// NOTE: this checks compilation only — a module that compiles but
/// does not export the `memory` / `alloc` / `run` ABI fails later,
/// at posting time, like any hand-placed plugin.
fn verify_wasm_compiles(wasm_bytes: &[u8], name: &str) -> anyhow::Result<()> {
    let dir = unique_temp_dir("plugin-check");
    std::fs::create_dir_all(&dir)?;
    let wasm_path = dir.join(format!("{name}.wasm"));
    let result = (|| -> anyhow::Result<()> {
        std::fs::write(&wasm_path, wasm_bytes)?;
        PluginSet::load(&dir)?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result.map_err(|e| {
        anyhow::anyhow!("plugin '{}' failed to compile under wasmi: {}", name, e)
    })
}

async fn download_wasm(url: &str) -> anyhow::Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("failed to download '{}': {}", url, e))?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("download of '{}' failed: HTTP {}", url, status);
    }
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_PLUGIN_DOWNLOAD_BYTES {
            anyhow::bail!(
                "download of '{}' is {} bytes, over the {} MiB limit",
                url,
                len,
                MAX_PLUGIN_DOWNLOAD_BYTES / (1024 * 1024)
            );
        }
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| anyhow::anyhow!("failed to read download '{}': {}", url, e))?;
    if bytes.len() > MAX_PLUGIN_DOWNLOAD_BYTES {
        anyhow::bail!(
            "download of '{}' is {} bytes, over the {} MiB limit",
            url,
            bytes.len(),
            MAX_PLUGIN_DOWNLOAD_BYTES / (1024 * 1024)
        );
    }
    Ok(bytes.to_vec())
}

/// Install a plugin from `source` into `plugins/` next to the schema
/// file (`schema_path`). `source` is a local directory (with
/// `plugin.toml` + the entrypoint `.wasm`), a local `.wasm` file, or
/// an `http(s)` URL to a raw `.wasm` file. A `.zip` URL is rejected —
/// there is no `zip` crate in Cargo.lock, so unpack the archive by
/// hand and install the directory. On ANY failure nothing is
/// installed and the error names the problem.
pub async fn install_plugin(
    schema_path: &str,
    source: &str,
    opts: &InstallOptions,
) -> anyhow::Result<InstalledPlugin> {
    let (manifest, wasm_bytes): (PluginManifest, Vec<u8>) =
        if source.starts_with("http://") || source.starts_with("https://") {
            if opts.name.is_none() || opts.version.is_none() {
                anyhow::bail!(
                    "installing from a URL needs --name <name> --version <version>: \
                     a raw .wasm has no manifest to read them from"
                );
            }
            let lower = source.to_ascii_lowercase();
            let path_part = lower.split(['?', '#']).next().unwrap_or("");
            if path_part.ends_with(".zip") {
                anyhow::bail!(
                    "URL '{}' points to a .zip archive, which this binary cannot unpack \
                     (no zip support): download it, unpack it by hand, then run \
                     'plugin install <directory>' on the unpacked folder",
                    source
                );
            }
            if !path_part.ends_with(".wasm") {
                anyhow::bail!(
                    "URL '{}' does not point to a .wasm file: only raw .wasm URLs are supported \
                     (a .zip needs manual unpacking — see docs/plugin-manifest.md)",
                    source
                );
            }
            let name = opts.name.clone().unwrap();
            let version = opts.version.clone().unwrap();
            validate_plugin_name(&name)?;
            validate_semver(&version)?;
            let bytes = download_wasm(source).await?;
            (PluginManifest::generated(&name, &version), bytes)
        } else {
            let path = Path::new(source);
            if !path.exists() {
                anyhow::bail!(
                    "plugin source '{}' does not exist: give a local directory (with plugin.toml), \
                     a local .wasm file, or an http(s) URL to a .wasm file",
                    source
                );
            }
            if path.is_dir() {
                if opts.name.is_some() || opts.version.is_some() {
                    anyhow::bail!(
                        "--name/--version are only for installing a bare .wasm file: \
                         a directory source already carries its name and version in plugin.toml"
                    );
                }
                let manifest_path = path.join("plugin.toml");
                let text = std::fs::read_to_string(&manifest_path).map_err(|e| {
                    anyhow::anyhow!(
                        "directory '{}' has no readable plugin.toml ({}): \
                         a plugin directory needs plugin.toml + the entrypoint .wasm",
                        source, e
                    )
                })?;
                let manifest = parse_manifest(&text).map_err(|e| {
                    anyhow::anyhow!("invalid manifest in '{}': {}", manifest_path.display(), e)
                })?;
                let wasm_path = path.join(&manifest.entrypoint);
                let bytes = std::fs::read(&wasm_path).map_err(|e| {
                    anyhow::anyhow!(
                        "plugin '{}': entrypoint '{}' not found in '{}' ({})",
                        manifest.name,
                        manifest.entrypoint,
                        source,
                        e
                    )
                })?;
                (manifest, bytes)
            } else if path.is_file() {
                let ext_ok = path
                    .extension()
                    .map(|e| e == "wasm")
                    .unwrap_or(false);
                if !ext_ok {
                    anyhow::bail!(
                        "plugin source '{}' is not a directory or a .wasm file",
                        source
                    );
                }
                let (Some(name), Some(version)) = (&opts.name, &opts.version) else {
                    anyhow::bail!(
                        "installing a bare .wasm file needs --name <name> --version <version>: \
                         there is no manifest to read them from"
                    );
                };
                validate_plugin_name(name)?;
                validate_semver(version)?;
                let bytes = std::fs::read(path)?;
                (PluginManifest::generated(name, version), bytes)
            } else {
                anyhow::bail!("plugin source '{}' is neither a file nor a directory", source);
            }
        };

    // Compile check first: a broken .wasm never reaches plugins/.
    verify_wasm_compiles(&wasm_bytes, &manifest.name)?;

    let plugins_dir = plugins_dir_for_schema(schema_path);
    let dir = plugins_dir.join(&manifest.name);
    let shim_path = plugins_dir.join(format!("{}.wasm", manifest.name));
    if (dir.exists() || shim_path.exists()) && !opts.force {
        anyhow::bail!(
            "plugin '{}' is already installed at {} (use --force to overwrite it)",
            manifest.name,
            dir.display()
        );
    }
    if opts.force {
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&shim_path);
    }
    std::fs::create_dir_all(&dir)?;
    let installed = (|| -> anyhow::Result<InstalledPlugin> {
        let wasm_path = dir.join(&manifest.entrypoint);
        std::fs::write(&wasm_path, &wasm_bytes)?;
        // Loader-compatibility copy: the startup loader only scans
        // top-level *.wasm (see the module header). Remove both on
        // uninstall / --force reinstall.
        std::fs::write(&shim_path, &wasm_bytes)?;
        std::fs::write(dir.join("plugin.toml"), manifest_to_toml(&manifest))?;
        Ok(InstalledPlugin {
            manifest,
            dir: dir.clone(),
            wasm_path,
        })
    })();
    match installed {
        Ok(p) => Ok(p),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::remove_file(&shim_path);
            Err(e)
        }
    }
}

/// One row of `plugin list`.
#[derive(Debug)]
pub struct InstalledEntry {
    pub name: String,
    pub version: String,
    pub description: String,
    pub entrypoint: String,
    /// Top-level `.wasm` with no manifest directory (hand-placed,
    /// pre-manifest plugin) — listed, not hidden.
    pub legacy: bool,
    /// Set when a manifest directory exists but its `plugin.toml`
    /// does not parse: the plugin is listed with this error.
    pub manifest_error: Option<String>,
}

/// List installed plugins: one entry per `plugins/<name>/` directory
/// with a manifest, plus legacy top-level `.wasm` files that have no
/// manifest directory. The loader-compatibility copies
/// (`plugins/<name>.wasm` next to a `plugins/<name>/` directory) are
/// NOT listed twice.
pub fn list_installed(schema_path: &str) -> anyhow::Result<Vec<InstalledEntry>> {
    let plugins_dir = plugins_dir_for_schema(schema_path);
    let mut entries: Vec<InstalledEntry> = vec![];
    if !plugins_dir.is_dir() {
        return Ok(entries);
    }
    let mut dir_entries: Vec<PathBuf> = std::fs::read_dir(&plugins_dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    dir_entries.sort();
    let mut manifest_names: Vec<String> = vec![];
    for path in &dir_entries {
        if !path.is_dir() {
            continue;
        }
        let Some(stem) = path.file_name().map(|s| s.to_string_lossy().to_string()) else {
            continue;
        };
        let manifest_path = path.join("plugin.toml");
        if !manifest_path.is_file() {
            continue;
        }
        manifest_names.push(stem.clone());
        match std::fs::read_to_string(&manifest_path)
            .map_err(|e| anyhow::anyhow!("{}", e))
            .and_then(|text| parse_manifest(&text))
        {
            Ok(m) => entries.push(InstalledEntry {
                name: m.name,
                version: m.version,
                description: m.description,
                entrypoint: m.entrypoint,
                legacy: false,
                manifest_error: None,
            }),
            Err(e) => entries.push(InstalledEntry {
                name: stem,
                version: "-".to_string(),
                description: String::new(),
                entrypoint: "-".to_string(),
                legacy: false,
                manifest_error: Some(e.to_string()),
            }),
        }
    }
    for path in &dir_entries {
        if !path.is_file() {
            continue;
        }
        if path.extension().map(|e| e != "wasm").unwrap_or(true) {
            continue;
        }
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if manifest_names.iter().any(|n| *n == stem) {
            continue; // loader-compatibility copy of a manifest plugin
        }
        entries.push(InstalledEntry {
            name: stem,
            version: "-".to_string(),
            description: String::new(),
            entrypoint: path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            legacy: true,
            manifest_error: None,
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

/// Remove an installed plugin: its `plugins/<name>/` directory and
/// the loader-compatibility copy `plugins/<name>.wasm`, if present.
/// An unknown name is an error — uninstall never silently succeeds.
pub fn uninstall_plugin(schema_path: &str, name: &str) -> anyhow::Result<PathBuf> {
    validate_plugin_name(name)?;
    let plugins_dir = plugins_dir_for_schema(schema_path);
    let dir = plugins_dir.join(name);
    let shim_path = plugins_dir.join(format!("{name}.wasm"));
    if !dir.is_dir() && !shim_path.is_file() {
        anyhow::bail!(
            "plugin '{}' is not installed (nothing at {})",
            name,
            dir.display()
        );
    }
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir)?;
    }
    if shim_path.is_file() {
        std::fs::remove_file(&shim_path)?;
    }
    Ok(dir)
}

fn print_plugin_usage() {
    println!("meta-erp plugin — install, list and uninstall WASM plugins");
    println!();
    println!("  meta-erp plugin install <source> [--name <name> --version <ver>] [--force] [schema.yaml]");
    println!("  meta-erp plugin list [schema.yaml]");
    println!("  meta-erp plugin uninstall <name> [schema.yaml]");
    println!();
    println!("Sources for install:");
    println!("  <directory>   a folder with plugin.toml + the entrypoint .wasm");
    println!("  <file.wasm>   a bare .wasm file (needs --name and --version)");
    println!("  <https://...> a URL to a raw .wasm file (needs --name and --version;");
    println!("                .zip URLs are NOT supported — unpack by hand, then");
    println!("                install the directory)");
    println!();
    println!("Plugins install into plugins/<name>/ next to the schema file");
    println!("(default schema.yaml). See docs/plugin-manifest.md for the");
    println!("manifest format and validation rules.");
}

/// The `plugin` subcommand: `meta-erp plugin <install|list|uninstall>
/// ...`. Called from main.rs before any schema/DB work — plugin
/// management needs only the schema path (to find `plugins/`), not a
/// running server. Prints human-readable output to stdout; any error
/// is an `Err` (main reports it and exits non-zero).
pub async fn run_plugin_cli(args: Vec<String>) -> anyhow::Result<()> {
    let mut rest = args.iter();
    let sub = rest.next().map(|s| s.as_str());
    match sub {
        None | Some("--help") | Some("-h") | Some("help") => {
            print_plugin_usage();
            return Ok(());
        }
        Some("install") => {
            let source: Option<String>;
            let mut schema_path = "schema.yaml".to_string();
            let mut opts = InstallOptions::default();
            let mut positional: Vec<String> = vec![];
            let mut it = rest.peekable();
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--name" => {
                        opts.name = Some(
                            it.next()
                                .ok_or_else(|| anyhow::anyhow!("--name needs a value"))?
                                .clone(),
                        );
                    }
                    "--version" => {
                        opts.version = Some(
                            it.next()
                                .ok_or_else(|| anyhow::anyhow!("--version needs a value"))?
                                .clone(),
                        );
                    }
                    "--force" => opts.force = true,
                    "--schema" => {
                        schema_path = it
                            .next()
                            .ok_or_else(|| anyhow::anyhow!("--schema needs a path"))?
                            .clone();
                    }
                    other if other.starts_with('-') => {
                        anyhow::bail!("unknown option '{}' for 'plugin install' (see --help)", other)
                    }
                    other => positional.push(other.to_string()),
                }
            }
            match positional.len() {
                0 => anyhow::bail!("'plugin install' needs a source: a directory, a .wasm file, or an http(s) URL"),
                1 => source = Some(positional.remove(0)),
                2 => {
                    source = Some(positional.remove(0));
                    schema_path = positional.remove(0);
                }
                _ => anyhow::bail!("'plugin install' takes one source and optionally a schema path"),
            }
            let installed = install_plugin(&schema_path, source.as_deref().unwrap(), &opts).await?;
            let m = &installed.manifest;
            println!("Installed plugin '{}' version {}", m.name, m.version);
            println!("  directory:   {}", installed.dir.display());
            println!("  entrypoint:  {}", installed.wasm_path.display());
            if !m.description.is_empty() {
                println!("  description: {}", m.description);
            }
            if !m.author.is_empty() {
                println!("  author:      {}", m.author);
            }
            println!("  engine:      {}", m.engine);
            println!("  hooks:       {}", m.hooks.join(", "));
            println!("Restart the server to load it (plugins load at startup).");
            Ok(())
        }
        Some("list") => {
            let mut schema_path = "schema.yaml".to_string();
            let mut positional: Vec<String> = vec![];
            let mut it = rest.peekable();
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--schema" => {
                        schema_path = it
                            .next()
                            .ok_or_else(|| anyhow::anyhow!("--schema needs a path"))?
                            .clone();
                    }
                    other if other.starts_with('-') => {
                        anyhow::bail!("unknown option '{}' for 'plugin list' (see --help)", other)
                    }
                    other => positional.push(other.to_string()),
                }
            }
            if positional.len() > 1 {
                anyhow::bail!("'plugin list' takes at most one schema path");
            }
            if let Some(p) = positional.into_iter().next() {
                schema_path = p;
            }
            let entries = list_installed(&schema_path)?;
            if entries.is_empty() {
                println!("no plugins installed");
                return Ok(());
            }
            for e in entries {
                if let Some(err) = &e.manifest_error {
                    println!("{}  {}  (invalid manifest: {})", e.name, e.version, err);
                } else if e.legacy {
                    println!(
                        "{}  (legacy, no manifest)  entrypoint: {}",
                        e.name, e.entrypoint
                    );
                } else {
                    println!("{}  {}  {}  entrypoint: {}", e.name, e.version, e.description, e.entrypoint);
                }
            }
            Ok(())
        }
        Some("uninstall") => {
            let name: Option<String>;
            let mut schema_path = "schema.yaml".to_string();
            let mut positional: Vec<String> = vec![];
            let mut it = rest.peekable();
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--schema" => {
                        schema_path = it
                            .next()
                            .ok_or_else(|| anyhow::anyhow!("--schema needs a path"))?
                            .clone();
                    }
                    other if other.starts_with('-') => {
                        anyhow::bail!("unknown option '{}' for 'plugin uninstall' (see --help)", other)
                    }
                    other => positional.push(other.to_string()),
                }
            }
            match positional.len() {
                0 => anyhow::bail!("'plugin uninstall' needs a plugin name"),
                1 => name = Some(positional.remove(0)),
                2 => {
                    name = Some(positional.remove(0));
                    schema_path = positional.remove(0);
                }
                _ => anyhow::bail!("'plugin uninstall' takes one name and optionally a schema path"),
            }
            let dir = uninstall_plugin(&schema_path, name.as_deref().unwrap())?;
            println!(
                "Uninstalled plugin '{}' (removed {})",
                name.unwrap(),
                dir.display()
            );
            Ok(())
        }
        Some(other) => {
            anyhow::bail!(
                "unknown plugin subcommand '{}' (expected install, list or uninstall; see 'plugin --help')",
                other
            )
        }
    }
}

#[cfg(test)]
mod manifest_tests {
    use super::*;

    fn valid_toml() -> &'static str {
        "name = \"hello\"\n\
         version = \"0.1.0\"\n\
         description = \"Says hello to every posting\"\n\
         author = \"meta-erp\"\n\
         entrypoint = \"hello.wasm\"\n\
         engine = \"meta-erp-plugin-v1\"\n\
         permissions = []\n\
         hooks = [\"post\"]\n"
    }

    #[test]
    fn valid_manifest_parses() {
        let m = parse_manifest(valid_toml()).expect("valid manifest");
        assert_eq!(m.name, "hello");
        assert_eq!(m.version, "0.1.0");
        assert_eq!(m.description, "Says hello to every posting");
        assert_eq!(m.author, "meta-erp");
        assert_eq!(m.entrypoint, "hello.wasm");
        assert_eq!(m.engine, PLUGIN_ENGINE);
        assert!(m.permissions.is_empty());
        assert_eq!(m.hooks, vec!["post".to_string()]);
    }

    #[test]
    fn minimal_manifest_gets_defaults() {
        let m = parse_manifest(
            "name = \"x\"\nversion = \"1.0.0\"\nentrypoint = \"x.wasm\"\nengine = \"meta-erp-plugin-v1\"\n",
        )
        .expect("minimal manifest");
        assert_eq!(m.description, "");
        assert_eq!(m.author, "");
        assert!(m.permissions.is_empty());
        assert_eq!(m.hooks, vec!["post".to_string()]);
    }

    #[test]
    fn manifest_round_trips_through_toml() {
        let m = parse_manifest(valid_toml()).unwrap();
        let text = manifest_to_toml(&m);
        let m2 = parse_manifest(&text).unwrap();
        assert_eq!(m, m2);
    }

    #[test]
    fn invalid_names_rejected() {
        for bad in ["", "Hello", "hello_world", "hello world", "-hello", "hello-", "a/b", "..", "a".repeat(65).as_str()] {
            let toml = format!(
                "name = \"{bad}\"\nversion = \"0.1.0\"\nentrypoint = \"x.wasm\"\nengine = \"meta-erp-plugin-v1\"\n"
            );
            assert!(parse_manifest(&toml).is_err(), "name '{}' must be rejected", bad);
        }
    }

    #[test]
    fn invalid_versions_rejected() {
        for bad in ["1.0", "v1.0.0", "1.0.0.0", "01.2.3", "1.2", "1.2.x", "", "1.2.3-", "1.2.3+", "1.2.3-alpha..1"] {
            let toml = format!(
                "name = \"hello\"\nversion = \"{bad}\"\nentrypoint = \"hello.wasm\"\nengine = \"meta-erp-plugin-v1\"\n"
            );
            assert!(parse_manifest(&toml).is_err(), "version '{}' must be rejected", bad);
        }
        // Valid semver variants pass.
        for good in ["0.1.0", "1.2.3-alpha.1", "1.2.3+build.5", "10.20.30-rc.1+exp.sha.5114f85"] {
            assert!(validate_semver(good).is_ok(), "version '{}' must be accepted", good);
        }
    }

    #[test]
    fn wrong_entrypoint_rejected() {
        for bad in ["other.wasm", "hello.wat", "../hello.wasm", "sub/hello.wasm", "hello.WASM"] {
            let toml = format!(
                "name = \"hello\"\nversion = \"0.1.0\"\nentrypoint = \"{bad}\"\nengine = \"meta-erp-plugin-v1\"\n"
            );
            assert!(parse_manifest(&toml).is_err(), "entrypoint '{}' must be rejected", bad);
        }
    }

    #[test]
    fn wrong_engine_rejected() {
        let m = parse_manifest(
            "name = \"hello\"\nversion = \"0.1.0\"\nentrypoint = \"hello.wasm\"\nengine = \"meta-erp-plugin-v2\"\n",
        );
        assert!(m.is_err());
        assert!(m.unwrap_err().to_string().contains("unsupported engine"));
    }

    #[test]
    fn non_empty_permissions_rejected() {
        let m = parse_manifest(
            "name = \"hello\"\nversion = \"0.1.0\"\nentrypoint = \"hello.wasm\"\nengine = \"meta-erp-plugin-v1\"\npermissions = [\"network\"]\n",
        );
        assert!(m.is_err());
        assert!(m.unwrap_err().to_string().contains("permissions"));
    }

    #[test]
    fn unknown_hook_rejected() {
        let m = parse_manifest(
            "name = \"hello\"\nversion = \"0.1.0\"\nentrypoint = \"hello.wasm\"\nengine = \"meta-erp-plugin-v1\"\nhooks = [\"pre\"]\n",
        );
        assert!(m.is_err());
        assert!(m.unwrap_err().to_string().contains("hook"));
    }

    #[test]
    fn missing_required_field_rejected() {
        for toml in [
            "version = \"0.1.0\"\nentrypoint = \"hello.wasm\"\nengine = \"meta-erp-plugin-v1\"\n",
            "name = \"hello\"\nentrypoint = \"hello.wasm\"\nengine = \"meta-erp-plugin-v1\"\n",
            "name = \"hello\"\nversion = \"0.1.0\"\nengine = \"meta-erp-plugin-v1\"\n",
            "name = \"hello\"\nversion = \"0.1.0\"\nentrypoint = \"hello.wasm\"\n",
        ] {
            assert!(parse_manifest(toml).is_err(), "missing field must be rejected: {}", toml);
        }
    }

    #[test]
    fn unknown_and_duplicate_keys_rejected() {
        let unknown = format!("{}\n Surprise = \"x\"\n", valid_toml());
        // Key case matters: 'Surprise' is not a known key.
        assert!(parse_manifest(&unknown).is_err());
        let dup = format!("{}\nname = \"other\"\n", valid_toml());
        assert!(parse_manifest(&dup).is_err());
    }

    #[test]
    fn malformed_toml_rejected() {
        for bad in [
            "name \"hello\"\n",                       // no '='
            "name = hello\n",                         // unquoted string
            "name = \"hello\n",                       // unterminated string
            "hooks = [post]\n",                       // unquoted array item
            "hooks = [\"post\"\n",                     // unterminated array
            "name = 42\n",                            // number value
            "[plugin]\nname = \"hello\"\n",           // sections unsupported
        ] {
            assert!(parse_manifest(bad).is_err(), "malformed TOML must be rejected: {}", bad);
        }
    }

    #[test]
    fn comments_and_blank_lines_ok() {
        let m = parse_manifest(
            "# a comment\n\nname = \"hello\" # trailing comment\nversion = \"0.1.0\"\nentrypoint = \"hello.wasm\" # another\nengine = \"meta-erp-plugin-v1\"\n",
        )
        .expect("comments must be fine");
        assert_eq!(m.name, "hello");
    }

    #[test]
    fn generated_manifest_validates() {
        let m = PluginManifest::generated("hello", "0.1.0");
        validate_manifest(&m).unwrap();
        assert_eq!(m.entrypoint, "hello.wasm");
    }
}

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

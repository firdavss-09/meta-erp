# Plugin manifest standard — `plugin.toml` (block 4, v1.0)

A meta-erp WASM plugin is distributed as a **directory** with two
files: a manifest and the compiled module. The manifest is what the
`plugin install` command reads, validates and stores; the `.wasm` is
what the server loads at startup and runs on every posting.

## The manifest file

File: `plugin.toml`, next to the `.wasm` file, TOML format. All
fields are top-level keys; sections (`[plugin]`) are not supported.
The parser is a strict subset: each line is `key = "string"` or
`key = ["a", "b"]`, with `#` comments and blank lines allowed.
Unknown keys, duplicate keys and non-string values are errors.

```toml
name = "hello"
version = "0.1.0"
description = "Example plugin: approves every posting"
author = "meta-erp"
entrypoint = "hello.wasm"
engine = "meta-erp-plugin-v1"
permissions = []
hooks = ["post"]
```

| Field | Required | Value |
|---|---|---|
| `name` | yes | Plugin id. `[a-z0-9-]`, 1–64 chars, must not start or end with `-`. Also the install directory name. |
| `version` | yes | Semver `MAJOR.MINOR.PATCH`, numeric, no leading zeros; optional `-prerelease` and/or `+build` suffixes (dot-separated `[0-9A-Za-z-]` identifiers). |
| `description` | no (default `""`) | Free text, shown by `plugin list`. |
| `author` | no (default `""`) | Free text. |
| `entrypoint` | yes | The `.wasm` filename. Must be exactly `<name>.wasm` — no path, no other name. |
| `engine` | yes | Must be exactly `meta-erp-plugin-v1`. Any other value is rejected: a future ABI version must not be silently loaded by an old binary. |
| `permissions` | no (default `[]`) | **Must be empty.** The plugin ABI has no host imports, so no permission can ever be granted; any entry is rejected with a clear error. |
| `hooks` | no (default `["post"]`) | When the plugin runs. Currently only `"post"` (run on document posting, after the Rhai script and the stock safety net, before any row is written) is valid. |

## Validation rules (all enforced by `plugin install`)

1. `name` matches `[a-z0-9-]` (1–64 chars, no leading/trailing `-`).
2. `version` is valid semver (see the table).
3. `engine` is exactly `meta-erp-plugin-v1`.
4. `entrypoint` is exactly `<name>.wasm` and that file exists in the
   source directory.
5. `permissions` is empty (any entry is rejected).
6. Every `hooks` entry is `"post"`.
7. No unknown or duplicate keys; all required fields present.

A manifest failing any rule is rejected with a message naming the
rule, a non-zero exit, and **nothing is installed**. The `.wasm` is
additionally verified to **compile under wasmi** (loaded through the
real `PluginSet::load` in a scratch directory) before anything is
copied — a plugin that fails to compile is rejected the same way.

Note what install does **not** check: a module that compiles but
does not export the `memory` / `alloc` / `run` ABI fails later, at
posting time, exactly like a hand-placed plugin. The ABI is
documented in `src/plugins.rs` and `examples/wasm-plugin/README.md`.

## Install layout

Plugins live in `plugins/` next to the schema file — the same
directory the server loads at startup (`plugins_dir_for_schema` in
`src/plugins.rs` is the single definition of that path, shared by
the server and the install command).

```
plugins/
  <name>/
    plugin.toml      # the validated manifest (canonical form)
    <name>.wasm      # the plugin module
  <name>.wasm        # loader-compatibility copy (see below)
```

**Why two copies of the `.wasm`?** The startup loader
(`PluginSet::load`) only scans top-level `*.wasm` files in
`plugins/` — it does not descend into subdirectories, and block 4
does not change the load path. The `plugins/<name>/<name>.wasm`
file is the canonical install; the `plugins/<name>.wasm` copy is
what the current loader actually reads. `plugin list` hides the
copy (it has a matching manifest directory) and `plugin uninstall`
removes both. When the loader learns to scan subdirectories, the
copy can go away; the manifest layout is already the canonical one.

Hand-placed top-level `.wasm` files with no manifest directory
(the pre-manifest way) still load at startup and are listed by
`plugin list` as `(legacy, no manifest)`.

## The `plugin` command

```bash
# Install from a directory (plugin.toml + .wasm)
meta-erp plugin install examples/plugin-hello/ [schema.yaml]

# Install a bare .wasm (manifest generated from the flags)
meta-erp plugin install path/to/thing.wasm --name thing --version 1.0.0 [schema.yaml]

# Install from a URL to a raw .wasm (needs --name/--version; max 64 MiB)
meta-erp plugin install https://example.com/thing.wasm --name thing --version 1.0.0 [schema.yaml]

# List installed plugins (empty dir prints "no plugins installed")
meta-erp plugin list [schema.yaml]

# Remove a plugin (its directory + the loader copy)
meta-erp plugin uninstall hello [schema.yaml]
```

- The schema path is optional (default `schema.yaml`) and only
  locates `plugins/`; the command needs no database or server.
- Install refuses to overwrite an existing install unless
  `--force` is given.
- `.zip` URLs are **not supported**: there is no `zip` crate in
  `Cargo.lock` and block 4 adds no new dependencies. Download the
  archive, unpack it by hand, then install the unpacked directory.
  A `.zip` URL fails with that exact advice.
- All three subcommands print human-readable output to stdout and
  exit non-zero with a clear message on failure.

## Worked examples

### 1. `hello` — approve everything, with a note

`examples/plugin-hello/` (Rust cdylib source + manifest + compiled
`hello.wasm`):

```toml
name = "hello"
version = "0.1.0"
description = "Example plugin: approves every posting, with a note in the post summary"
author = "meta-erp"
entrypoint = "hello.wasm"
engine = "meta-erp-plugin-v1"
permissions = []
hooks = ["post"]
```

```bash
$ ./meta-erp plugin install examples/plugin-hello/
Installed plugin 'hello' version 0.1.0
  directory:   plugins/hello
  entrypoint:  plugins/hello/hello.wasm
  description: Example plugin: approves every posting, with a note in the post summary
  author:      meta-erp
  engine:      meta-erp-plugin-v1
  hooks:       post
Restart the server to load it (plugins load at startup).
```

After a restart, posting a document reports
`"plugin_notes": ["hello: hello plugin: posting approved"]`.

### 2. `reject-expensive` — reject totals over 1000

The existing example from `plugins-src/reject-expensive/`, with a
manifest added (the `.wasm` is already compiled in
`examples/wasm-plugin/reject-expensive.wasm`):

```toml
name = "reject-expensive"
version = "0.1.0"
description = "Rejects postings whose total exceeds 1000"
author = "meta-erp"
entrypoint = "reject-expensive.wasm"
engine = "meta-erp-plugin-v1"
permissions = []
hooks = ["post"]
```

Put `plugin.toml` + `reject-expensive.wasm` in a directory and
install it the same way. A posting with total 1500 then fails with
400 `plugin 'reject-expensive' rejected the posting: total exceeds
1000` and the transaction rolls back; a posting with total 500
passes with the note `reject-expensive: total within limit`.

## See also

- `src/plugins.rs` — the runtime (`PluginSet::load`, `run_all`) and
  the manifest/install helpers (`parse_manifest`, `install_plugin`,
  `list_installed`, `uninstall_plugin`) with unit tests.
- `examples/wasm-plugin/README.md` — the plugin ABI and the two
  pre-manifest example plugins.
- `examples/plugin-hello/README.md` — build + install notes for the
  manifest example.

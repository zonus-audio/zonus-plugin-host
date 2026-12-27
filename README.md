# zonus-plugin-host

Plugin hosting for Zonus.

| crate | licence | what |
|---|---|---|
| `zonus-plugin-api` | MIT OR Apache-2.0 | the instance interface the engine programs against (CLAP-shaped threading), the Zonus device extension trait, and a fake plugin for tests |
| `zonus-plugin-host` | GPL-3.0-only | CLAP, VST3, AU, LV2 and JSFX, and the out-of-process scanner |
| `zonus-clap-test-plugin` | GPL-3.0-only | a CLAP bundle for the host's tests (never shipped) |
| `zonus-vst3-test-plugin` | GPL-3.0-only | a VST3 plugin for the host's tests (never shipped) |
| `zonus-ysfx-sys` | Apache-2.0 | ysfx (JSFX), JoepVanlier's fork, the library only, vendored and built with `cc`; bindings by `scripts/regenerate-ysfx-bindings.sh` |
| `zonus-lv2-sys` | ISC | lilv, suil, serd, sord, sratom, zix and the LV2 headers, vendored from their release tarballs and built with `cc`; bindings by `scripts/regenerate-lv2-bindings.sh` |
| `zonus-lv2-test-plugin` | GPL-3.0-only | an LV2 plugin with a Cocoa UI for the host's tests (never shipped) |

**Licence:** per crate, see the table. `deny-permissive.toml` checks that `zonus-plugin-api` stays free of copyleft.

**Part of:** [Zonus](https://github.com/zonus-audio/zonus), a digital audio workstation.

## Naming a plug-in, and its state

A project names a plug-in by a `PluginRef` (`format`, `id`, `name`, `vendor`, `version`; never a
path), and `PluginRef::resolve` finds it among the plug-ins a scan returned. `format` and `id` alone
decide; with several copies installed the one of the same `version` is taken, else the first in scan
order. An unknown one is a `PluginError::NotFound` that names it.

`save_state` returns and `load_state` takes a `PluginState`: named parts of raw bytes. How they are
written to a file is the application's business. A required part that is missing or malformed is a
`PluginError::BadState`; a part with an unknown name is ignored; an empty part is still a part and
has to be stored.

| format | `id` | state parts |
|---|---|---|
| `clap` | the plug-in ID | `data` |
| `vst3` | the class ID, 32 upper-case hex digits, the same text on every system | `component`, optional `controller` |
| `au` | `type,subtype,manufacturer` | `data`: the class info as a binary property list |
| `lv2` | the plug-in's URI | `data`: the state as Turtle |
| `jsfx` | the file's path inside its effects folder, with `/` | `sliders`: per slider a `u32` index and an `f64` value, little-endian; `data`: what `@serialize` wrote |

In an LV2 state a file inside the plug-in's bundle is stored relative to the bundle. Any other file
(a sample the person chose) keeps its absolute path, so it is found again on the same machine only.

The CLAP host is a port of the C++ app's own (`src/plugins/Clap*`). The Zonus extensions are specified in `zonus-device-sdk/docs/clap-extensions.md`.

## Working here

```bash
cargo test                                   # includes tests/clap_installed.rs: real installed plugins, if any
cargo deny check licenses bans sources
cargo deny --config deny-permissive.toml --manifest-path crates/zonus-plugin-api/Cargo.toml check licenses bans sources
```

- The CLAP bindings and the Zonus extensions come from a `zonus-device-sdk` checkout **beside**
  this repository (`../zonus-device-sdk`), as in the app's
  `rs/.deps`; the app's `rs/libs.toml` pins its tag. In a worktree of this repository, make that
  sibling a symlink to a `zonus-device-sdk` checkout.
- `crates/zonus-clap-test-plugin` is a CLAP bundle the host's tests build and load (into
  `target/test-plugin`): three plugins in one file, every Zonus extension, and thread checks that
  count violations. Its counters are read through exported `zonus_test_plugin_*` functions.
- `zonus-plugin-scan --cache <file.json> [dirs]` scans out of process (each file in a child of
  its own) and writes the cache the app reads (`zonus_plugin_host::scan::ScanCache`).
- `ZONUS_CLAP_LOG=1` also prints plugins' info-level log messages (warnings and errors always).

- Everything in the repository is English: code, comments, commit messages, documentation.
- Commit subjects follow `type(scope): sentence` with types `feat|fix|refactor|docs|chore`.
- Source files stay under 1000 lines (600 is the target); split a type across modules along a
  named seam rather than letting a file grow.
- Code contributions are not accepted yet; see [CONTRIBUTING.md](CONTRIBUTING.md).

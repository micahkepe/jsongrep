# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- **Breaking:** the automaton internals are no longer public. The fields of
  `QueryDFA` are private, `is_accepting_state`, `transition`,
  `get_field_symbol_id`, `get_index_symbol_id` and `DFAQueryEngine` are
  crate-private, and `QueryNFA` and the Glushkov helpers (`contains_empty_word`,
  `compute_first_set`, `compute_last_set`, `compute_follows_set`) are no longer
  re-exported from `jsongrep::query`. Use `QueryDFA::find` instead of
  `DFAQueryEngine::find_with_dfa`.

### Added

- `QueryDFA::num_states` returns the number of DFA states, and
  `QueryDFA::matches_root` tells whether the query matches the document root.
- `QueryDFABuilder::build_many` compiles several queries into one `QueryDFA`, so
  one walk of a document runs all of them. `QueryDFA::find_with_queries` reports
  each matched value once, as a `QueryMatch` with the indices of the queries
  that matched it.

## [0.11.0] - 2026-12-12

### Added

- `QueryDFA::new` parses and compiles a query string with the default options,
  and `QueryDFA::builder` returns a `QueryDFABuilder` for compiling
  case-insensitively (`ignore_case`), with a different state budget
  (`max_states`, `unbounded`), or from a `Query` (`build_from_query`). Both cap
  determinization at `DEFAULT_MAX_DFA_STATES` (2^18) states by default.
- `QueryDFA::for_each_match_in_element(index, &json, visit)` searches `json`
  as if it were element `index` of a top-level array, so a stream of records
  (such as JSONL) can be searched one record at a time with the same paths and
  matches as the whole array, without allocating per record.
- A `cli` feature, on by default, builds the `jg` binary. Library users can
  set `default-features = false` to depend on only `pest`, `serde` and
  `serde_json_borrow` instead of also compiling `clap`, `ignore`, `globset`,
  `colored`, `memmap2` and the rest of the binary's dependencies.
- Colored CLI output for command line options in the style of `cargo`.

### Fixed

- Fix first set computation in NDA so that `?` or `*` on a multi-step group at
  the start of a query gives the correct matches.
- Apply YAML merge keys (`<<: *b`) in YAML input, so `prod.host` finds a key
  that comes from the merged mapping instead of it staying under a literal `<<`
  key. Keys set locally still win over merged ones.
- When whoever reads `jg`'s output stops early (`jg --files | head -1`), `jg`
  now stops quietly in every mode instead of sometimes failing with
  `Error: Broken pipe` and exit status 2, as ripgrep does.
- `--depth` without files reads standard input (`cat doc.json | jg --depth`)
  instead of failing with "Query string required".

### Removed

- The `jsongrep::cli` and `jsongrep::commands` modules are no longer part of
  the library. They were the `jg` binary's internals (input decoding, colored
  output, man page generation) and now live in the binary itself.
- `QueryDFA::for_each_match` was removed. Use `QueryDFA::find` or
  `QueryDFA::find_limited` instead.
- The `QueryDFA::from_query*` constructors were removed in favor of
  `QueryDFA::new` and `QueryDFA::builder`. Note that the replacements are
  bounded by default; call `unbounded()` to keep the old behavior of
  `from_query`, `from_query_str` and their `*_ignore_case` variants:

  | Removed                                    | Replacement                                                      |
  | ------------------------------------------ | ---------------------------------------------------------------- |
  | `from_query(&q)`                           | `builder().unbounded().build_from_query(&q)`                     |
  | `from_query_ignore_case(&q)`               | `builder().ignore_case(true).unbounded().build_from_query(&q)`   |
  | `from_query_str(s)`                        | `new(s)` (bounded) or `builder().unbounded().build(s)`           |
  | `from_query_str_ignore_case(s)`            | `builder().ignore_case(true).build(s)`                           |
  | `from_query_bounded(&q, n)`                | `builder().max_states(n).build_from_query(&q)`                   |
  | `from_query_bounded_ignore_case(&q, n)`    | `builder().ignore_case(true).max_states(n).build_from_query(&q)` |
  | `from_query_str_bounded(s, n)`             | `builder().max_states(n).build(s)`                               |
  | `from_query_str_bounded_ignore_case(s, n)` | `builder().ignore_case(true).max_states(n).build(s)`             |

- The `jg generate` subcommand was replaced by a `--generate <KIND>` flag, as in
  ripgrep, so `jg generate file.json` searches for a field named `generate`
  instead of failing. Man pages go to stdout, and completions are also
  available for PowerShell and Elvish:

  | Removed                     | Replacement                    |
  | --------------------------- | ------------------------------ |
  | `jg generate shell <SHELL>` | `jg --generate <SHELL>`        |
  | `jg generate man -o DIR`    | `jg --generate man > DIR/jg.1` |

### Changed

- `jg --help` lists the actual ways to call `jg` (`<QUERY> [FILE]...`,
  `--files [PATH]...`, `--depth [FILE]...`, `--generate <KIND>`) instead of
  `[QUERY] [FILE]... [COMMAND]`.
- `jsongrep::grep` returns `QueryCompileError` instead of `QueryParseError`,
  since it now also fails when a query needs more than
  `DEFAULT_MAX_DFA_STATES` states.

- JSONL input is searched one line at a time, and matches are printed as soon as
  their line has been read, so `tail -f app.log.jsonl | jg -f jsonl '[*].error'`
  works. `-q`, `-l` and `-m N` stop reading once they are satisfied. If a line
  is malformed, matches from the lines before it are printed before the error.
  Queries that match the whole array (such as `''`) and `--depth` still read all
  of the input first.
- `-m 0` no longer opens, reads or parses its inputs, since nothing can match,
  and it prints nothing, also with `--count`, as grep and ripgrep do.

## [0.10.0] - 2026-08-27

### Added

- Bounded DFA compilation for untrusted queries:
  `QueryDFA::from_query_bounded`, `from_query_bounded_ignore_case`,
  `from_query_str_bounded`, `from_query_str_bounded_ignore_case`, with new
  error types `StateLimitExceeded` and `QueryCompileError`. Subset
  construction is worst-case exponential; the budget turns a potential
  memory/CPU blowup into a clean "query is too complex" error.
- The `jg` CLI caps query compilation at 2^18 DFA states (a clean error
  after ~0.4 s worst case instead of unbounded time/memory), and the WASM
  playground at 2^16.
- `-r`/`--raw-output`: print matched strings without JSON quotes or escaping
  (like `jq -r`), enabling `VAR=$(... | jg -r field)` shell pipelines.
- `-q`/`--quiet`: suppress stdout entirely; communicate via exit status
  only (errors still print to stderr).
- Multiple file arguments: `jg 'query' a.json b.yaml ...` compiles the
  query once and runs it against each file with per-file format
  autodetection, ripgrep-style file headings (TTY) or `file:` prefixes on
  counts, error-continue behaviour like grep (a bad file is reported and
  the rest still run), and `-l`/`--files-with-matches` to list only files
  containing at least one match.
  - Directory entries are walked (via `ignore` crate). For example, you can also
    do `jg 'query' some-dir a.yaml ...`.
- Property-based test suite (`tests/properties.rs`, using `proptest`):
  parsing never panics on arbitrary or DSL-alphabet input, every parsed
  query compiles to a DFA without panicking, and `Query` display always
  produces parseable syntax that stabilizes under repeated reparse. These
  properties guard the whole input space behind the display round-trip
  fixes below.
- `-m`/`--max-count <NUM>`: stop searching after NUM matches per input
  file. Each document's traversal terminates as soon as its limit is
  reached, so `--max-count 1` on a large document only pays for the work
  up to the first match.
- `QueryDFA::find_limited` and `QueryDFA::for_each_match` public API
  methods for bounded and streaming query execution without materializing
  all matches.
- `-g`/ `--glob` option for filtering directories listed in the file paths.
- `--files` option for displaying files that would have been searched.
- `-o, --output <OUTPUT>` option for output format of results.
- Nix flake for `nix build` / `nix run` / `nix develop` (using
  [crane](https://crane.dev)).

### Fixed

- `/regex/` queries no longer panic: the parser now rejects them with a clean
  "not implemented yet" error (`QueryParseError::UnsupportedFeature`) instead
  of letting DFA construction hit `unimplemented!()` from the CLI, library,
  and WASM playground.
- Array index `[18446744073709551615]` (`usize::MAX`) no longer overflows
  (panic in debug builds, silent wrap in release); it now matches nothing,
  which is correct since an element at that index cannot exist.
- `--porcelain` now does what its help text says for match output too:
  colors are forced off (previously still colored on a TTY) and
  `--compact` is implied, so output is one machine-parseable JSON value
  per line. Previously only the `--count`/`--depth` labels were
  affected.
- Quoted fields now decode UTF-16 surrogate pairs (`\uXXXX\uXXXX`) into the
  code point they encode, matching `serde_json`, so fields named with emoji
  and other non-BMP characters can be queried via their JSON escape form.
  Previously both halves were silently dropped, producing a wrong (often
  empty) field name. A surrogate half that is not part of a valid high+low
  pair is now a parse error instead of being silently discarded.
- Chained array accesses now parse: `foo[0][1]`, `foo[0][1:3][*]`, etc.
  Previously the grammar allowed only one array access per step, so these
  familiar jq/JSONPath forms were rejected with a parse error and users had
  to write `foo[0].[1]` instead (which remains valid and is the canonical
  display form). A trailing `?`/`*` modifier binds to the last access,
  matching the existing single-access behaviour.
- `Query` display no longer renders `foo.*` (field then field wildcard) as
  `foo*`, which reparsed as `foo` repeated zero or more times - a different
  query. Likewise `foo*.[0]` no longer renders as `foo*[0]`, which did not
  reparse at all. The `.` separator is now omitted only between a bare field
  and its array access, so displaying and reparsing a query preserves its
  meaning.
- `Query` display now parenthesizes a `?`/`*` operand that itself carries a
  modifier: `(foo?)*` used to display as `foo?*`, which does not reparse
  (the grammar allows one modifier per step). Redundant parentheses around
  a single plain step still collapse (`(foo)?` displays as `foo?`). A
  modifier on an empty operand (reachable via `QueryBuilder::new()
.optional()`) now displays as the empty query it denotes instead of an
  unparseable bare `?`.
- `Query` display elides sequence elements that display as the empty query
  (the identity of concatenation), instead of emitting unparseable forms
  like `foo..bar` for a hand-built sequence containing an empty
  subsequence.
- Reading from process substitution (`jg query <(curl ...)`) and FIFOs
  now works; previously mmap was attempted on non-regular files, which
  silently failed. Input is now read as raw bytes with a fallback to
  buffered reads for non-regular or small files.

### Breaking

- `QueryParseError` gains the `UnsupportedFeature` variant and is now
  `#[non_exhaustive]`; downstream exhaustive matches need a wildcard arm.
- `/regex/` query strings now return a parse error instead of parsing
  successfully (and panicking on execution).
- `jsongrep::utils::write_colored_result` now takes a `WriteOptions` struct
  instead of separate `pretty`, `show_path`, and `raw` parameters.
- `QueryDFA::key_to_key_id` type changed from `HashMap<Rc, usize>` to
  `HashMap<String, usize>`.
- Exit codes now follow grep/ripgrep conventions by default: 0 = at least
  one match, 1 = no match, 2 = error. Previously `jg` exited 0 regardless
  of whether anything matched.
- `jg --depth "<query>" file` no longer silently ignores the query slot;
  `--depth` now takes only file arguments (`jg --depth file...`).
- Removed `QueryDFA::index_in_range`.

### Performance

- DFA document traversal rewritten as a visitor with `ControlFlow`-based early
  exit; `find_limited` and `for_each_match` stop traversing as soon as the
  caller is satisfied.
- Subset construction reworked around fixed-width bitsets and a precomputed
  label-to-symbol table, eliminating per-symbol work in the inner loop.
- Per-key `Rc<String>` allocations eliminated on the document-walk hot path;
  field lookups now probe the key map with a borrowed `&str` and reuse the
  interned alphabet `Rc` for matched path elements.
- JSONL parsing reworked to parse each line independently instead of building a
  synthetic `[...]` JSON string, avoiding a second full-input-sized allocation.
- Broken-pipe handling moved into `write_colored_result` so the caller stops
  formatting remaining results immediately.

### Changed

- CI now tests on macOS and Windows in addition to Ubuntu (the platforms
  release binaries ship for), adds an MSRV check (`rust-version = "1.88"`,
  required by let-chains under edition 2024), caches builds with
  `rust-cache`, runs clippy over all targets including benches (with a
  shallow schemastore submodule fetch for the bench fixtures), and treats
  rustdoc warnings as errors. Third-party actions are pinned to commit
  SHAs.
- Release workflow: `cargo publish` is now gated on a test run and on all
  five release binaries building (publishing is irreversible); third-party
  actions are pinned to commit SHAs, including the Homebrew bump action
  which holds a push-capable PAT and was previously pinned to a moving
  branch; checkout action unified to v6.
- CI adds `cargo-deny` for supply chain auditing; security advisories
  RUSTSEC-2026-0186 (`memmap2`) and RUSTSEC-2026-0190 (`anyhow`) fixed.

## [0.9.0] - 2026-04-18

### Added

- Interactive WASM playground
  ([#31](https://github.com/micahkepe/jsongrep/pull/31)) &rarr; viewable at
  [https://micahkepe.com/jsongrep/playground/](https://micahkepe.com/jsongrep/playground/)
- `--porcelain` flag &rarr; outputs explicit machine-readable output (mimics
  `git` convention) (#32)

### Changed

- `--count`/ `--depth` are now mutually exclusive
  - Previously, either could be used in combination, but with the addition of
    `--porcelain`, which strips the "Found matches"/"Depth" prefixes from the
    output, the bare count/depth results would be indistinguishable
  - Explicitly makes these options mutually exclusive via `clap`'s
    `conflicts_with` attribute
    provided
- `--count`/ `--depth` now imply `--no-display` &rarr; these options are solely
  for matches and document analysis, do not need display of the results,
  especially for `--depth`, which now does not need a query string.
- `--depth` no longer requires a query string &rarr; sole positional argument is
  treated as the file, e.g., `jg --depth foo.json`

  > [!NOTE]
  > Still maintains backwards compatibility with old invocation `jg --depth "<query>" foo.json`

### Breaking

- BREAKING CHANGE: `--count`/ `--depth` are now **mutually exclusive**
- BREAKING CHANGE: `jsongrep::query::QueryEngine` marked as deprecated, prefer
  `QueryDFA::find` directly.

## [0.8.1] - 2026-03-30

### Fixed

- Range query upper bound silently ignored &rarr; `[1:3]` behaved as `[1:]`
  ([#27](https://github.com/micahkepe/jsongrep/issues/27))
- `[:n]` range queries parsed incorrectly due to ambiguous pest grammar;
  replaced with explicit `range_start`/`range_end` sub-rules
- Missing Kleene star in `QueryBuilder` example

### Added

- winget installation instructions (`winget install jsongrep`)
- Parser tests for all range query variants (`[m:n]`, `[m:]`, `[:n]`, `[:]`)

### Changed

- `documentation` and `keywords` entries added to `Cargo.toml` metadata

## [0.8.0] - 2026-03-28

### Added

- Multi-format input support via `-f` / `--format` flag: YAML, TOML,
  JSONL/NDJSON, CBOR, and MessagePack
- Auto-detection of input format from file extension (`.yaml`, `.yml`, `.toml`,
  `.jsonl`, `.ndjson`, `.cbor`, `.msgpack`, `.mp`)
- Feature flags for optional format dependencies (`yaml`, `toml`, `cbor`,
  `msgpack`), all enabled by default via `all-formats`
- JSONL/NDJSON support with no extra dependencies &rarr; lines are wrapped into
  a JSON array where array indices map to line numbers
- `Display` impl for `Format` enum for user-facing error messages
- Homebrew formula auto-bump workflow on release
- CI: `--no-default-features` build check and `cargo fmt --check`

### Changed

- Project description updated to reflect multi-format support
- `all-formats` is now the default feature set &rarr; `cargo install jsongrep`
  includes all format support out of the box
- README rewritten: added Multi-Format Input section, fixed `jq` comparison
  wording, noted Homebrew auto-installs completions and man pages

## [0.7.0] - 2026-02-22

### Added

- `-i` / `--ignore-case` flag for case-insensitive field name matching
- `QueryDFA::from_query_ignore_case` and `QueryDFA::from_query_str_ignore_case`
  public API methods for building case-insensitive DFAs
- Criterion benchmark suite comparing `jsongrep` against `jsonpath-rust`,
  `jmespath`, `jaq`, and `jql` across four benchmark groups (document parse,
  query compile, query search, end-to-end)
- XLarge benchmark tier using citylots.json (190 MB GeoJSON) for real-world
  scale testing
- `just bench-download` recipe to fetch `citylots.json` for XLarge benchmark
- `just bench-publish` recipe to publish Criterion HTML reports to gh-pages
  (orphaned branch)

## [0.6.0] - 2026-02-15

### Added

- `-F` / `--fixed-string` CLI flag that treats the query as a literal field name
  and searches at any depth (equivalent to `(* | [*])*."<literal>"`)
- `--with-path` / `--no-path` flags for controlling path header display
- TTY-aware path header suppression: headers are shown when output is a
  terminal and hidden when piped, following ripgrep conventions

### Fixed

- Quoted field names with special characters (e.g., `/endpoint`) now correctly
  round-trip through parsing, escaping, and matching
- Don't display root path in colorized output - no longer prints `:` when
  no query is provided (e.g, `cat data.json | jg ""`)
- `jg generate man` now correctly prefixes all subcommand man pages with
  `jg-` (e.g., `jg-generate-shell.1` instead of `generate-shell.1`)
- `jg generate man` now overwrites existing man pages instead of failing
  with `AlreadyExists`, making version upgrades seamless

### Changed

- **BREAKING**: `jsongrep::utils::write_colored_result` now takes a
  `show_path: bool` parameter to control path header display
- Updated README usage examples to reflect `-F` flag and current output format
- Updated README with more examples and comparisons to `jq`

## [0.5.1] - 2026-02-14

### Fixed

- Updated README examples to reflect the new path-prefixed output format
- Updated library dependency version in README from `0.3` to `0.5`

## [0.5.0] - 2026-02-14

### Added

- Syntax-highlighted JSON output using the `colored` crate — keys in cyan,
  strings in green, numbers in yellow, Booleans in bold yellow, null in
  dimmed red
- Each query result now displays its matched JSON path as a colored header
  (e.g., `prizes.[4].laureates.[1]:`) above the value
- `Display` impl for `PathType` for human-readable path rendering
- New `utils` module with `write_colored_result` for colorized output and
  `depth()` (moved from `lib.rs`)

### Changed

- **BREAKING**: CLI output format changed from a single JSON array of all
  results to individual values, each preceded by its matched path. Scripts
  parsing the old `[...]` array output will need updating.
- **BREAKING**: `jsongrep::depth()` moved to `jsongrep::utils::depth()`
- `PathType` is now publicly re-exported from the `query` module
- Input parsing extracted into `parse_input_content` function
- Output uses a single locked `BufWriter<Stdout>` with explicit flush

### Fixed

- Broken pipe errors when piping to `less` or `head` are now silently
  handled instead of printing an error

## [0.4.1] - 2026-02-01

### Added

- `field!` macro for constructing field queries (e.g., `field!("foo")` =>
  `Query::Field("foo".to_string())`)
- `Query::field` method for constructing field queries from type `T: Into<String>`
  for convenience (e.g., `Query::field("foo")`)

### Fixed

- Fixed incorrect example query in README

## [0.4.0] - 2026-02-01

### Changed

- Removed `tokenizer` module from public API (was unused)

### Documentation

- Documented experimental regex support for pattern matching in queries
- Updated README with regular path syntax description

### Internal

- Addressed Clippy lints

## [0.3.0] - 2025-11-21

### Changed

- **BREAKING**: Migrated from custom `JSONValue` type to `serde_json::Value` for
  better compatibility with the Rust ecosystem
- **BREAKING**: Removed custom `schema` module (JSON schema validation
  functionality)
- Simplified JSON handling by leveraging `serde_json` directly
- Updated all query engine implementations to work with `serde_json::Value`

### Fixed

- Fixed JSON parsing in CLI to properly parse input files instead of wrapping
  them as strings

### Internal

- Refactored test utilities to use `serde_json::Map` instead of `HashMap`
- Moved `depth()` function from `JSONValue` method to standalone function in
  `lib.rs`
- Cleaned up type conversions throughout the codebase

## [0.2.0] - 2025-08-14

### Added

- Shell completion and man page generate with `generate` subcommand
- Pull request template for GitHub

### Changed

- Updated README with new instructions for `generate` subcommand and updated
  grammar syntax description

### Fixed

- Track `Cargo.lock` for dependencies
- Various Clippy warnings

## [0.1.2] - 2025-08-09

### Fixed

- Metadata in Cargo.toml had incorrect homepage URL
- GitHub Actions workflow to create GitHub releases

## [0.1.1] - 2025-08-09

### Added

- Initial release
- Support for simple queries and wildcards
  - Field access, index access, and wildcard access
  - Sequences and disjunctions
  - Kleene star
  - Optionals

[Unreleased]: https://github.com/micahkepe/jsongrep/compare/v0.11.0...HEAD
[0.11.0]: https://github.com/micahkepe/jsongrep/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/micahkepe/jsongrep/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/micahkepe/jsongrep/compare/v0.8.1...v0.9.0
[0.8.1]: https://github.com/micahkepe/jsongrep/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/micahkepe/jsongrep/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/micahkepe/jsongrep/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/micahkepe/jsongrep/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/micahkepe/jsongrep/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/micahkepe/jsongrep/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/micahkepe/jsongrep/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/micahkepe/jsongrep/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/micahkepe/jsongrep/releases/tag/v0.3.0
[0.2.0]: https://github.com/micahkepe/jsongrep/releases/tag/v0.2.0
[0.1.2]: https://github.com/micahkepe/jsongrep/releases/tag/v0.1.2
[0.1.1]: https://github.com/micahkepe/jsongrep/releases/tag/v0.1.1

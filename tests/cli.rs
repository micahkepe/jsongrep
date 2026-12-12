//! Integration test suite for `jsongrep` CLI.
use assert_cmd::Command;
use std::io::Write as _;

/// Path to the `simple.json` file.
const SIMPLE_JSON_FILEPATH: &str = "tests/data/simple/simple.json";

/// Path to the `simple.jsonl` file.
const SIMPLE_JSONL_FILEPATH: &str = "tests/data/simple/simple.jsonl";

/// Path to the `simple.yaml` file.
const SIMPLE_YAML_FILEPATH: &str = "tests/data/simple/simple.yaml";

/// Path to the `simple.toml` file.
const SIMPLE_TOML_FILEPATH: &str = "tests/data/simple/simple.toml";

/// The canonical simple.json content, embedded at compile time for generating
/// binary test fixtures (`CBOR`, `MessagePack`) without checking in opaque blobs.
const SIMPLE_JSON_STR: &str = include_str!("data/simple/simple.json");

/// Helper function to run the `main` binary with the given arguments and return a
/// [`assert_cmd::assert::Assert`].
fn run_main(args: &[&str]) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("jg").expect("Failed to find main binary");
    cmd.args(args);
    cmd.assert()
}

/// Helper function to run the `main` binary with the given arguments and return a
/// [`assert_cmd::assert::Assert`].
fn run_main_from(
    args: &[&str],
    from: &std::path::Path,
) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("jg").expect("Failed to find main binary");
    cmd.current_dir(from);
    cmd.args(args);
    cmd.assert()
}

/// Write `data` into a temporary file with the given `suffix` (e.g. ".cbor") and return the
/// [`tempfile::NamedTempFile`] handle. The file stays alive as long as the handle is held.
fn temp_file_with(suffix: &str, data: &[u8]) -> tempfile::NamedTempFile {
    let mut f = tempfile::Builder::new()
        .suffix(suffix)
        .tempfile()
        .expect("create temp file");
    f.write_all(data).expect("write temp file");
    f.flush().expect("flush temp file");
    f
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, fs, path::PathBuf};

    use super::*;
    use serde_json::Value;
    use tempfile::TempDir;

    #[test]
    fn nonexistent_field_simple_query() {
        let output = run_main(&["does.not.exist", SIMPLE_JSON_FILEPATH])
            .failure()
            .code(1)
            .get_output()
            .stdout
            .clone();
        let output_str =
            String::from_utf8(output).expect("Invalid UTF-8 output");

        assert!(
            output_str.trim().is_empty(),
            "Expected no output for nonexistent field, got: {output_str:?}"
        );
    }

    #[test]
    fn nonexistent_file() {
        let assert = run_main(&["", ""]);
        assert.failure();
    }

    #[test]
    fn invalid_query() {
        let assert = run_main(&["unclosed\"", SIMPLE_JSON_FILEPATH]);
        assert.failure().code(2);
    }

    #[test]
    fn regex_query_errors_cleanly_instead_of_panicking() {
        // /regex/ syntax is grammar-valid but unimplemented; it must exit
        // with a normal error (code 1), not a panic (code 101).
        let assert = run_main(&["/foo.*/", SIMPLE_JSON_FILEPATH]);
        let assert = assert.failure().code(2);
        let stderr = String::from_utf8(assert.get_output().stderr.clone())
            .expect("Invalid UTF-8 output");
        assert!(
            stderr.contains("not implemented"),
            "expected a clean unsupported-feature error, got: {stderr:?}"
        );
        assert!(
            !stderr.contains("panicked"),
            "regex query must not panic: {stderr:?}"
        );
    }

    #[test]
    fn usize_max_index_no_panic() {
        let query = format!("[{}]", usize::MAX);
        let output = run_main(&[
            &query,
            SIMPLE_JSON_FILEPATH,
            "--count",
            "--no-display",
            "--porcelain",
        ])
        .failure()
        .code(1) // no match
        .get_output()
        .stdout
        .clone();
        let output_str =
            String::from_utf8(output).expect("Invalid UTF-8 output");
        assert_eq!(output_str.trim(), "0");
    }

    #[test]
    fn simple_query() {
        // Test a simple query "age" on simple.json. The output format is a
        // path header line followed by the JSON value, e.g.:
        //   "age":
        //   32
        // NOTE: --with-path is needed because assert_cmd captures stdout
        // via pipe, so path headers are auto-hidden without it.
        let assert = run_main(&["age", SIMPLE_JSON_FILEPATH, "--with-path"])
            .success()
            .code(0);
        let output_str = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");

        let mut lines = output_str.lines();
        let path_line = lines.next().expect("expected path header line");
        assert_eq!(path_line, "age:");

        let value_str: String = lines.collect::<Vec<_>>().join("\n");
        let output_json: Value = serde_json::from_str(value_str.trim())
            .expect("Failed to parse output JSON");
        let expected_json: Value =
            serde_json::from_str("32").expect("Failed to parse expected JSON");

        assert_eq!(output_json, expected_json);
    }

    #[test]
    fn chained_array_accesses_match() {
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["-f", "json", "grid[1][0]", "--no-path", "--compact"])
            .write_stdin(r#"{"grid": [[1, 2], [3, 4]]}"#)
            .assert()
            .success()
            .code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert_eq!(
            output.trim(),
            "3",
            "chained accesses grid[1][0] should match the nested element"
        );
    }

    #[test]
    fn repeated_group_at_query_start_matches_zero_repetitions() {
        let cases = [
            (
                "(children.[*])*.name",
                r#"{"name": "root", "children": [{"name": "kid"}]}"#,
                "\"root\"\n\"kid\"",
            ),
            ("(a.b)?.c", r#"{"b": {"c": 5}, "c": 1}"#, "1"),
        ];
        for (query, input, expected) in cases {
            let mut cmd =
                Command::cargo_bin("jg").expect("Failed to find main binary");
            let assert = cmd
                .args(["-f", "json", query, "--no-path", "--compact"])
                .write_stdin(input)
                .assert()
                .success();
            let output = String::from_utf8(assert.get_output().stdout.clone())
                .expect("Invalid UTF-8 output");
            assert_eq!(output.trim(), expected, "query {query}");
        }
    }

    // ==============================================================================
    // Quoted field and --fixed-string tests
    // ==============================================================================

    #[test]
    fn quoted_field_query_matches() {
        let assert = run_main(&[
            r#"paths."/activities""#,
            "tests/data/openapi_paths.json",
            "--count",
            "--no-display",
        ])
        .success()
        .code(0);
        let output_str = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");

        assert!(
            output_str.contains('1'),
            "Expected 1 match for quoted field query, got: {output_str:?}"
        );
    }

    #[test]
    fn quoted_field_surrogate_pair_escape_matches() {
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["-f", "json", r#""\uD83D\uDE00""#, "--no-path", "--compact"])
            .write_stdin(r#"{"😀": "grin"}"#)
            .assert()
            .success()
            .code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert_eq!(
            output.trim(),
            r#""grin""#,
            "surrogate-pair escape should match the emoji key"
        );
    }

    #[test]
    fn quoted_field_lone_surrogate_is_clean_error() {
        let assert =
            run_main(&[r#""\uD83D""#, SIMPLE_JSON_FILEPATH]).failure().code(2);
        let stderr = String::from_utf8(assert.get_output().stderr.clone())
            .expect("Invalid UTF-8 output");
        assert!(
            stderr.contains("lone surrogate"),
            "expected lone surrogate parse error, got: {stderr:?}"
        );
    }

    #[test]
    fn fixed_string_finds_key_at_any_depth() {
        let assert =
            run_main(&["-F", "/activities", "tests/data/openapi_paths.json"])
                .success()
                .code(0);
        let output_str = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");

        // Should find the "/activities" key and output its value
        assert!(
            !output_str.trim().is_empty(),
            "Expected output for -F '/activities', got empty"
        );
    }

    #[test]
    fn fixed_string_count() {
        let assert = run_main(&[
            "-F",
            "/activities",
            "tests/data/openapi_paths.json",
            "--count",
            "--no-display",
        ])
        .success()
        .code(0);
        let output_str = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");

        // Only "/activities" should match, not "/activities/{id}"
        assert!(
            output_str.contains('1'),
            "Expected exactly 1 match for -F '/activities', got: {output_str:?}"
        );
    }

    #[test]
    fn fixed_string_no_match() {
        let output =
            run_main(&["-F", "/nonexistent", "tests/data/openapi_paths.json"])
                .failure()
                .code(1)
                .get_output()
                .stdout
                .clone();
        let output_str =
            String::from_utf8(output).expect("Invalid UTF-8 output");

        assert!(
            output_str.trim().is_empty(),
            "Expected no output for nonexistent fixed string, got: {output_str:?}"
        );
    }

    // ==============================================================================
    // Porcelain output tests
    // ==============================================================================

    #[test]
    fn porcelain_match_output_is_compact_json_lines() {
        // --porcelain must imply --compact: one JSON value per line, no
        // pretty-printing, parseable by line-oriented consumers.
        let output = query_stdin_output(
            &["--porcelain", "--no-path", "users[*]"],
            r#"{"users": [{"a": 1}, {"b": 2}]}"#,
        );
        assert_eq!(output, "{\"a\":1}\n{\"b\":2}\n");
        for line in output.lines() {
            serde_json::from_str::<Value>(line)
                .expect("each porcelain line must be valid JSON");
        }
    }

    #[test]
    fn porcelain_output_has_no_ansi_escapes() {
        // Even if color would otherwise be forced on, porcelain wins.
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["--porcelain", "--with-path", "a"])
            .env("CLICOLOR_FORCE", "1")
            .write_stdin(r#"{"a": {"nested": true}}"#)
            .assert()
            .success();
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert!(
            !output.contains('\u{1b}'),
            "porcelain output must not contain ANSI escapes: {output:?}"
        );
        assert_eq!(output, "a:\n{\"nested\":true}\n");
    }

    // ==============================================================================
    // Raw output (-r) tests
    // ==============================================================================

    #[test]
    fn raw_output_unquotes_strings() {
        let output = query_stdin_output(
            &["-r", "name", "--no-path"],
            r#"{"name": "Ada Lovelace"}"#,
        );
        assert_eq!(output, "Ada Lovelace\n");
    }

    #[test]
    fn raw_output_decodes_escapes() {
        // \n and \" in the JSON source must come out as real characters.
        let output = query_stdin_output(
            &["-r", "msg", "--no-path"],
            r#"{"msg": "line1\nline\"2\""}"#,
        );
        assert_eq!(output, "line1\nline\"2\"\n");
    }

    #[test]
    fn raw_output_empty_string_is_bare_newline() {
        let output =
            query_stdin_output(&["-r", "s", "--no-path"], r#"{"s": ""}"#);
        assert_eq!(output, "\n");
    }

    #[test]
    fn raw_output_preserves_trailing_newline_plus_record_newline() {
        // jq -r prints the string contents then its own record newline.
        let output =
            query_stdin_output(&["-r", "s", "--no-path"], r#"{"s": "x\n"}"#);
        assert_eq!(output, "x\n\n");
    }

    #[test]
    fn raw_output_with_path_header() {
        let output = query_stdin_output(
            &["-r", "name", "--with-path"],
            r#"{"name": "Ada"}"#,
        );
        assert_eq!(output, "name:\nAda\n");
    }

    #[test]
    fn raw_output_leaves_non_strings_as_json() {
        let output = query_stdin_output(
            &["-r", "*", "--no-path", "--compact"],
            r#"{"n": 42, "b": true, "o": {"k": "v"}}"#,
        );
        assert_eq!(output, "42\ntrue\n{\"k\":\"v\"}\n");
    }

    #[test]
    fn raw_output_only_affects_top_level_strings() {
        // A string nested inside a matched object keeps its JSON quoting.
        let output = query_stdin_output(
            &["-r", "user", "--no-path", "--compact"],
            r#"{"user": {"name": "Ada"}}"#,
        );
        assert_eq!(output, "{\"name\":\"Ada\"}\n");
    }

    // ==============================================================================
    // Exit status and quiet (-q) tests
    // ==============================================================================

    #[test]
    fn exit_status_zero_on_match() {
        run_main(&["age", SIMPLE_JSON_FILEPATH]).success().code(0);
    }

    #[test]
    fn exit_status_one_on_no_match() {
        run_main(&["does.not.exist", SIMPLE_JSON_FILEPATH]).failure().code(1);
    }

    #[test]
    fn exit_status_two_on_error() {
        run_main(&["age", "/nonexistent/file.json"]).failure().code(2);
    }

    #[test]
    fn quiet_suppresses_output_and_sets_status() {
        let assert =
            run_main(&["-q", "age", SIMPLE_JSON_FILEPATH]).success().code(0);
        let output = assert.get_output();
        assert!(
            output.stdout.is_empty(),
            "-q must print nothing on match, got: {:?}",
            String::from_utf8_lossy(&output.stdout)
        );

        let assert = run_main(&["-q", "does.not.exist", SIMPLE_JSON_FILEPATH])
            .failure()
            .code(1);
        assert!(
            assert.get_output().stdout.is_empty(),
            "-q must print nothing on no-match"
        );
    }

    #[test]
    fn quiet_conflicts_with_count() {
        run_main(&["-q", "--count", "age", SIMPLE_JSON_FILEPATH])
            .failure()
            .code(2);
    }

    // ==============================================================================
    // Multiple file arguments
    // ==============================================================================

    #[test]
    fn multi_file_headings_and_matches() {
        let a = temp_file_with(".json", br#"{"name": "from-a"}"#);
        let b = temp_file_with(".json", br#"{"name": "from-b"}"#);
        let a_path = a.path().to_str().expect("path").to_string();
        let b_path = b.path().to_str().expect("path").to_string();

        let output = run_main(&["name", &a_path, &b_path, "--compact"])
            .success()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let output = String::from_utf8(output).expect("Invalid UTF-8 output");

        let expected =
            format!("{a_path}\n\"from-a\"\n\n{b_path}\n\"from-b\"\n");
        assert_eq!(output, expected);
    }

    #[test]
    fn multi_file_heading_only_for_files_with_matches() {
        let a = temp_file_with(".json", br#"{"name": "hit"}"#);
        let b = temp_file_with(".json", br#"{"other": 1}"#);
        let a_path = a.path().to_str().expect("path").to_string();
        let b_path = b.path().to_str().expect("path").to_string();

        let output = run_main(&["name", &a_path, &b_path, "--compact"])
            .success()
            .get_output()
            .stdout
            .clone();
        let output = String::from_utf8(output).expect("Invalid UTF-8 output");

        assert!(output.contains(&a_path));
        assert!(
            !output.contains(&b_path),
            "file with no matches must not get a heading: {output:?}"
        );
    }

    #[test]
    fn multi_file_mixed_formats() {
        let a = temp_file_with(".json", br#"{"host": "json-host"}"#);
        let b = temp_file_with(".yaml", b"host: yaml-host\n");
        let a_path = a.path().to_str().expect("path").to_string();
        let b_path = b.path().to_str().expect("path").to_string();

        let output = run_main(&["host", &a_path, &b_path, "--compact"])
            .success()
            .get_output()
            .stdout
            .clone();
        let output = String::from_utf8(output).expect("Invalid UTF-8 output");
        assert!(output.contains("\"json-host\""));
        assert!(output.contains("\"yaml-host\""));
    }

    #[test]
    fn files_with_matches_lists_only_hits() {
        let a = temp_file_with(".json", br#"{"name": "hit"}"#);
        let b = temp_file_with(".json", br#"{"other": 1}"#);
        let a_path = a.path().to_str().expect("path").to_string();
        let b_path = b.path().to_str().expect("path").to_string();

        let output = run_main(&["-l", "name", &a_path, &b_path])
            .success()
            .get_output()
            .stdout
            .clone();
        let output = String::from_utf8(output).expect("Invalid UTF-8 output");
        assert_eq!(output.trim(), a_path);
    }

    #[test]
    fn multi_file_count_per_file() {
        let a = temp_file_with(".json", br#"{"x": 1, "y": 2}"#);
        let b = temp_file_with(".json", br#"{"z": 3}"#);
        let a_path = a.path().to_str().expect("path").to_string();
        let b_path = b.path().to_str().expect("path").to_string();

        let output = run_main(&["*", &a_path, &b_path, "--count"])
            .success()
            .get_output()
            .stdout
            .clone();
        let output = String::from_utf8(output).expect("Invalid UTF-8 output");
        assert_eq!(output, format!("{a_path}:2\n{b_path}:1\n"));
    }

    #[test]
    fn multi_file_error_continues_with_remaining() {
        let a = temp_file_with(".json", br#"{"name": "still-searched"}"#);
        let a_path = a.path().to_str().expect("path").to_string();

        let assert = run_main(&[
            "name",
            "/nonexistent/missing.json",
            &a_path,
            "--compact",
        ])
        .failure();
        let output = assert.get_output();
        let stdout =
            String::from_utf8(output.stdout.clone()).expect("utf8 stdout");
        let stderr =
            String::from_utf8(output.stderr.clone()).expect("utf8 stderr");

        assert!(
            stdout.contains("\"still-searched\""),
            "remaining files must still be searched: {stdout:?}"
        );
        assert!(
            stderr.contains("missing.json"),
            "failure must be attributed to the file: {stderr:?}"
        );
    }

    #[test]
    fn multi_file_count_porcelain_has_no_ansi() {
        let a = temp_file_with(".json", br#"{"x": 1}"#);
        let b = temp_file_with(".json", br#"{"y": 2}"#);
        let a_path = a.path().to_str().expect("path").to_string();
        let b_path = b.path().to_str().expect("path").to_string();

        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["*", &a_path, &b_path, "--count", "--porcelain"])
            .env("CLICOLOR_FORCE", "1")
            .assert()
            .success();
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert!(
            !output.contains('\u{1b}'),
            "porcelain multi-count must be uncolored: {output:?}"
        );
        assert_eq!(output, format!("{a_path}:1\n{b_path}:1\n"));
    }

    #[test]
    fn depth_multiple_files_all_processed() {
        let a = temp_file_with(".json", br#"{"a": {"b": 1}}"#);
        let b = temp_file_with(".json", br#"{"x": 1}"#);
        let a_path = a.path().to_str().expect("path").to_string();
        let b_path = b.path().to_str().expect("path").to_string();

        let output = run_main(&["--depth", &a_path, &b_path, "--porcelain"])
            .success()
            .get_output()
            .stdout
            .clone();
        let output = String::from_utf8(output).expect("Invalid UTF-8 output");
        assert_eq!(output, format!("{a_path}:3\n{b_path}:2\n"));
    }

    #[test]
    fn depth_multi_file_error_continues() {
        let a = temp_file_with(".json", br#"{"a": 1}"#);
        let b = temp_file_with(".json", br#"{"b": {"c": 1}}"#);
        let a_path = a.path().to_str().expect("path").to_string();
        let b_path = b.path().to_str().expect("path").to_string();

        let assert = run_main(&[
            "--depth",
            &a_path,
            "/nonexistent/missing.json",
            &b_path,
            "--porcelain",
        ])
        .failure();
        let output = assert.get_output();
        let stdout =
            String::from_utf8(output.stdout.clone()).expect("utf8 stdout");
        let stderr =
            String::from_utf8(output.stderr.clone()).expect("utf8 stderr");
        assert!(
            stdout.contains(&format!("{a_path}:2")),
            "first file must be processed: {stdout:?}"
        );
        assert!(
            stdout.contains(&format!("{b_path}:3")),
            "file after the failing one must still be processed: {stdout:?}"
        );
        assert!(stderr.contains("missing.json"));
    }

    #[test]
    fn single_file_output_unchanged_by_multi_support() {
        let output = run_main(&["age", SIMPLE_JSON_FILEPATH, "--compact"])
            .success()
            .get_output()
            .stdout
            .clone();
        let output = String::from_utf8(output).expect("Invalid UTF-8 output");
        assert_eq!(output.trim(), "32");
    }

    // ==============================================================================
    // --max-count tests
    // ==============================================================================

    #[test]
    fn max_count_limits_matches() {
        let output = run_main(&[
            "[*].id",
            SIMPLE_JSONL_FILEPATH,
            "--max-count",
            "2",
            "--count",
            "--no-display",
            "--porcelain",
        ])
        .success()
        .code(0)
        .get_output()
        .stdout
        .clone();
        let output_str =
            String::from_utf8(output).expect("Invalid UTF-8 output");
        assert_eq!(
            output_str.trim(),
            "2",
            "--max-count 2 should cap matches at 2"
        );
    }

    #[test]
    fn max_count_larger_than_matches_returns_all() {
        let output = run_main(&[
            "[*].id",
            SIMPLE_JSONL_FILEPATH,
            "-m",
            "100",
            "--count",
            "--no-display",
            "--porcelain",
        ])
        .success()
        .code(0)
        .get_output()
        .stdout
        .clone();
        let output_str =
            String::from_utf8(output).expect("Invalid UTF-8 output");
        assert_eq!(
            output_str.trim(),
            "3",
            "-m larger than the match count should return all matches"
        );
    }

    #[test]
    fn max_count_zero_prints_nothing_and_skips_inputs() {
        // The first input is not valid and the second does not exist, so
        // opening or parsing either one would fail.
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a.jsonl");
        let missing = dir.path().join("missing.jsonl");
        std::fs::write(
            &a,
            "{\"id\": oops}
",
        )
        .unwrap();
        let (a, missing) = (a.to_str().unwrap(), missing.to_str().unwrap());

        for extra in [&[][..], &["--count"][..]] {
            let mut args = vec!["id", a, missing, "-m", "0", "--porcelain"];
            args.extend(extra);
            run_main(&args).code(1).stdout("").stderr("");
        }

        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        cmd.args(["id", "-m", "0", "--count", "--porcelain"])
            .write_stdin("not json")
            .assert()
            .code(1)
            .stdout("");
    }

    // ==============================================================================
    // Path header display tests
    // ==============================================================================

    #[test]
    fn no_path_flag_suppresses_headers() {
        let assert = run_main(&["age", SIMPLE_JSON_FILEPATH, "--no-path"])
            .success()
            .code(0);
        let output_str = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");

        assert!(
            !output_str.contains("age:"),
            "Expected no path header with --no-path, got: {output_str:?}"
        );
        assert!(
            output_str.contains("32"),
            "Expected value to be present, got: {output_str:?}"
        );
    }

    #[test]
    fn with_path_flag_shows_headers() {
        let assert = run_main(&["age", SIMPLE_JSON_FILEPATH, "--with-path"])
            .success()
            .code(0);
        let output_str = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");

        assert!(
            output_str.contains("age:"),
            "Expected path header with --with-path, got: {output_str:?}"
        );
    }

    #[test]
    fn path_flags_are_mutually_exclusive() {
        run_main(&["age", SIMPLE_JSON_FILEPATH, "--with-path", "--no-path"])
            .failure();
    }

    // ==============================================================================
    // Multi-format input tests
    // ==============================================================================

    /// Helper: get the compact, no-path output of a query so we can compare
    /// across formats without worrying about whitespace differences.
    fn query_output(args: &[&str]) -> String {
        let assert = run_main(args).success().code(0);
        String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output")
    }

    /// Like [`query_output`], but pipes `stdin` into the process.
    fn query_stdin_output(args: &[&str], stdin: impl Into<Vec<u8>>) -> String {
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd.args(args).write_stdin(stdin).assert().success();
        String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output")
    }

    /// Reference outputs from the canonical JSON file, used to verify that
    /// each format produces identical results after conversion.
    fn json_reference(query: &str) -> String {
        query_output(&[query, SIMPLE_JSON_FILEPATH, "--no-path", "--compact"])
    }

    // ---------- JSONL ----------

    #[test]
    fn jsonl_auto_detect_from_extension() {
        let output = query_output(&[
            "[0].email",
            SIMPLE_JSONL_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(
            output.trim(),
            r#""bguise0@indiegogo.com""#,
            "JSONL auto-detect should return exact first email"
        );
    }

    #[test]
    fn jsonl_explicit_format_flag() {
        let output = query_output(&[
            "-f",
            "jsonl",
            "[2].email",
            SIMPLE_JSONL_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(
            output.trim(),
            r#""brosling2@forbes.com""#,
            "JSONL explicit flag should index correctly (line 3 = [2])"
        );
    }

    #[test]
    fn jsonl_wildcard_returns_all_lines() {
        let output = query_output(&[
            "[*].id",
            SIMPLE_JSONL_FILEPATH,
            "--no-path",
            "--compact",
            "--count",
            "--no-display",
        ]);
        assert!(
            output.contains('3'),
            "JSONL [*].id should match all 3 lines, got: {output:?}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn non_regular_file_input_works() {
        // FIFOs (and process substitution, `jg q <(...)`) cannot be mmap'd;
        // jg must fall back to reading them.
        let dir = tempfile::tempdir().expect("create temp dir");
        let fifo_path = dir.path().join("input.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .expect("run mkfifo");
        assert!(status.success(), "mkfifo failed");

        // Writing blocks until the reader (jg) opens the pipe, so write from
        // a separate thread.
        let writer = std::thread::spawn({
            let fifo_path = fifo_path.clone();
            move || {
                std::fs::write(&fifo_path, br#"{"a": 41}"#)
                    .expect("write to fifo");
            }
        });

        let output = query_output(&[
            "a",
            fifo_path.to_str().expect("fifo path"),
            "--no-path",
            "--compact",
        ]);
        writer.join().expect("join writer thread");
        assert_eq!(output.trim(), "41");
    }

    #[test]
    fn large_file_parses_correctly() {
        // Files at or above the mmap threshold (1 MiB) go through the
        // memory-mapped path; verify it still parses and matches.
        let mut big = String::from(r#"{"pad": ""#);
        big.push_str(&"x".repeat(2 * 1024 * 1024));
        big.push_str(r#"", "answer": 42}"#);
        let tmp = temp_file_with(".json", big.as_bytes());

        let output = query_output(&[
            "answer",
            tmp.path().to_str().expect("temp path"),
            "--no-path",
            "--compact",
        ]);
        assert_eq!(output.trim(), "42");
    }

    #[test]
    fn jsonl_parse_error_reports_line_number() {
        // Line 2 is malformed; the error must point at the user's actual
        // line, not a position inside an internal buffer.
        let jsonl_content = "{\"id\": 1}\n{\"id\": oops}\n{\"id\": 3}\n";
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["-f", "jsonl", "[*].id"])
            .write_stdin(jsonl_content)
            .assert()
            .failure();
        let stderr = String::from_utf8(assert.get_output().stderr.clone())
            .expect("Invalid UTF-8 output");
        assert!(
            stderr.contains("Failed to parse JSONL line 2"),
            "JSONL parse error should name line 2, got: {stderr:?}"
        );
    }

    #[test]
    fn jsonl_crlf_line_endings() {
        let jsonl_content = "{\"id\": 1}\r\n{\"id\": 2}\r\n";
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args([
                "-f",
                "jsonl",
                "[*].id",
                "--count",
                "--no-display",
                "--porcelain",
            ])
            .write_stdin(jsonl_content)
            .assert()
            .success();
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert_eq!(
            output.trim(),
            "2",
            "CRLF-terminated JSONL records should parse"
        );
    }

    #[test]
    fn jsonl_blank_lines_are_skipped() {
        let jsonl_content = "{\"id\": 1}\n\n   \n{\"id\": 2}\n";
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args([
                "-f",
                "jsonl",
                "[*].id",
                "--count",
                "--no-display",
                "--porcelain",
            ])
            .write_stdin(jsonl_content)
            .assert()
            .success();
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert_eq!(output.trim(), "2", "blank JSONL lines should be skipped");
    }

    #[test]
    fn jsonl_stdin_with_format_flag() {
        let jsonl_content =
            std::fs::read_to_string(SIMPLE_JSONL_FILEPATH).expect("read jsonl");
        let output = query_stdin_output(
            &["-f", "jsonl", "[0].email", "--no-path", "--compact"],
            jsonl_content,
        );
        assert_eq!(
            output.trim(),
            r#""bguise0@indiegogo.com""#,
            "JSONL via stdin should produce exact output"
        );
    }

    /// Starts `jg` with `args` on a stdin pipe that stays open, and a
    /// thread that sends each stdout line back over a channel.
    fn spawn_jg_on_pipe(
        args: &[&str],
    ) -> (
        std::process::Child,
        std::process::ChildStdin,
        std::sync::mpsc::Receiver<String>,
    ) {
        use std::io::BufRead as _;
        use std::process::Stdio;

        let mut child =
            std::process::Command::new(assert_cmd::cargo::cargo_bin("jg"))
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn jg");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        (child, stdin, rx)
    }

    /// Waits up to 10 seconds for `child` to exit on its own.
    fn wait_with_timeout(
        child: &mut std::process::Child,
    ) -> std::process::ExitStatus {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                return status;
            }
            if std::time::Instant::now() > deadline {
                child.kill().ok();
                panic!("jg did not exit while its stdin was still open");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn jsonl_prints_matches_before_input_ends() {
        let timeout = std::time::Duration::from_secs(10);
        let (mut child, mut stdin, rx) = spawn_jg_on_pipe(&[
            "-f",
            "jsonl",
            "[*].id",
            "--no-path",
            "--compact",
        ]);
        writeln!(stdin, "{{\"id\": 1}}").unwrap();
        stdin.flush().unwrap();
        assert_eq!(rx.recv_timeout(timeout).expect("first match"), "1");
        writeln!(stdin, "{{\"name\": \"x\"}}\n{{\"id\": 2}}").unwrap();
        stdin.flush().unwrap();
        assert_eq!(rx.recv_timeout(timeout).expect("second match"), "2");
        drop(stdin);
        assert!(wait_with_timeout(&mut child).success());
    }

    #[test]
    fn jsonl_prints_match_while_next_line_is_incomplete() {
        let timeout = std::time::Duration::from_secs(10);
        let (mut child, mut stdin, rx) = spawn_jg_on_pipe(&[
            "-f",
            "jsonl",
            "[*].id",
            "--no-path",
            "--compact",
        ]);
        // A matching line and the start of the next one, in one write.
        write!(stdin, "{{\"id\": 1}}\n{{\"id\"").unwrap();
        stdin.flush().unwrap();
        assert_eq!(rx.recv_timeout(timeout).expect("first match"), "1");
        writeln!(stdin, ": 2}}").unwrap();
        drop(stdin);
        assert_eq!(rx.recv_timeout(timeout).expect("second match"), "2");
        assert!(wait_with_timeout(&mut child).success());
    }

    #[test]
    fn jsonl_max_count_exits_without_waiting_for_more_input() {
        let (mut child, mut stdin, rx) = spawn_jg_on_pipe(&[
            "-f",
            "jsonl",
            "-m",
            "2",
            "[*].id",
            "--no-path",
            "--compact",
        ]);
        writeln!(stdin, "{{\"id\": 1}}\n{{\"id\": 2}}\n{{\"id\": 3}}").unwrap();
        stdin.flush().unwrap();
        // stdin stays open: jg must stop after the second match by itself.
        assert!(wait_with_timeout(&mut child).success());
        drop(stdin);
        assert_eq!(rx.iter().collect::<Vec<_>>(), ["1", "2"]);
    }

    #[test]
    fn jsonl_quiet_exits_on_first_match() {
        let (mut child, mut stdin, _rx) =
            spawn_jg_on_pipe(&["-f", "jsonl", "-q", "[*].id"]);
        writeln!(stdin, "{{\"name\": \"x\"}}\n{{\"id\": 1}}").unwrap();
        stdin.flush().unwrap();
        assert!(wait_with_timeout(&mut child).success());
    }

    #[test]
    fn jsonl_index_queries_count_records_not_lines() {
        // Blank lines are not records, so `[1]` is the second record.
        let output = query_stdin_output(
            &["-f", "jsonl", "[1].id", "--with-path", "--compact"],
            "{\"id\": 1}\n\n{\"id\": 2}\n{\"id\": 3}\n",
        );
        assert_eq!(output, "[1].id:\n2\n");
    }

    #[test]
    fn jsonl_bad_line_keeps_earlier_matches() {
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["-f", "jsonl", "[*].id", "--no-path", "--compact"])
            .write_stdin("{\"id\": 1}\n{\"id\": oops}\n{\"id\": 3}\n")
            .assert()
            .code(2);
        let stdout = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert_eq!(stdout, "1\n");
    }

    #[test]
    fn jsonl_root_query_still_sees_whole_input() {
        let output = query_stdin_output(
            &["-f", "jsonl", "", "--no-path", "--compact"],
            "{\"id\": 1}\n{\"id\": 2}\n",
        );
        assert_eq!(output.trim(), r#"[{"id":1},{"id":2}]"#);
    }

    #[test]
    fn jsonl_count_and_files_with_matches_per_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a.jsonl");
        let b = dir.path().join("b.jsonl");
        std::fs::write(&a, "{\"id\": 1}\n{\"id\": 2}\n").unwrap();
        std::fs::write(&b, "{\"name\": \"x\"}\n").unwrap();
        let (a, b) = (a.to_str().unwrap(), b.to_str().unwrap());

        let counts = query_output(&["[*].id", a, b, "--count", "--porcelain"]);
        assert_eq!(counts, format!("{a}:2\n{b}:0\n"));

        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd.args(["-l", "[*].id", a, b]).assert().success();
        let listed = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert_eq!(listed, format!("{a}\n"));
    }

    // ---------- YAML ----------

    #[test]
    fn yaml_merge_keys_are_applied() {
        let f = temp_file_with(
            ".yaml",
            b"base: &b\n  host: x\n  port: 80\nprod:\n  <<: *b\n  port: 443\n",
        );
        let path = f.path().to_str().expect("path").to_string();

        let output = run_main(&["prod.host", &path, "--no-path", "--compact"])
            .success()
            .get_output()
            .stdout
            .clone();
        assert_eq!(String::from_utf8(output).expect("utf8").trim(), "\"x\"");

        let output = run_main(&["prod.port", &path, "--no-path", "--compact"])
            .success()
            .get_output()
            .stdout
            .clone();
        assert_eq!(String::from_utf8(output).expect("utf8").trim(), "443");
    }

    #[test]
    fn yaml_scalar_field() {
        let output = query_output(&[
            "age",
            SIMPLE_YAML_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(output.trim(), json_reference("age").trim());
    }

    #[test]
    fn yaml_nested_field() {
        let output = query_output(&[
            "name.first",
            SIMPLE_YAML_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(
            output.trim(),
            json_reference("name.first").trim(),
            "YAML nested field should match JSON equivalent"
        );
    }

    #[test]
    fn yaml_array_field() {
        let output = query_output(&[
            "hobbies",
            SIMPLE_YAML_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(
            output.trim(),
            json_reference("hobbies").trim(),
            "YAML array field should match JSON equivalent"
        );
    }

    #[test]
    fn yaml_explicit_format_flag() {
        let output = query_output(&[
            "-f",
            "yaml",
            "name.last",
            SIMPLE_YAML_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(output.trim(), json_reference("name.last").trim(),);
    }

    // ---------- TOML ----------

    #[test]
    fn toml_datetimes_are_strings() {
        let f = temp_file_with(
            ".toml",
            b"when = 2026-03-01T10:00:00Z\nday = 2026-03-01\nat = 07:32:00\n",
        );
        let path = f.path().to_str().expect("path").to_string();

        let output = run_main(&["*", &path, "--no-path", "--compact"])
            .success()
            .get_output()
            .stdout
            .clone();
        let output = String::from_utf8(output).expect("Invalid UTF-8 output");
        assert_eq!(
            output.lines().collect::<Vec<_>>(),
            vec!["\"2026-03-01T10:00:00Z\"", "\"2026-03-01\"", "\"07:32:00\""]
        );
    }

    #[test]
    fn toml_scalar_field() {
        let output = query_output(&[
            "age",
            SIMPLE_TOML_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(output.trim(), json_reference("age").trim());
    }

    #[test]
    fn toml_nested_field() {
        let output = query_output(&[
            "name.first",
            SIMPLE_TOML_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(
            output.trim(),
            json_reference("name.first").trim(),
            "TOML nested field should match JSON equivalent"
        );
    }

    #[test]
    fn toml_array_field() {
        let output = query_output(&[
            "hobbies",
            SIMPLE_TOML_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(
            output.trim(),
            json_reference("hobbies").trim(),
            "TOML array field should match JSON equivalent"
        );
    }

    #[test]
    fn toml_explicit_format_flag() {
        let output = query_output(&[
            "-f",
            "toml",
            "name.last",
            SIMPLE_TOML_FILEPATH,
            "--no-path",
            "--compact",
        ]);
        assert_eq!(output.trim(), json_reference("name.last").trim(),);
    }

    // ---------- CBOR ----------

    /// Generate a CBOR temp file from the canonical simple.json.
    fn cbor_temp(suffix: &str) -> tempfile::NamedTempFile {
        let value: serde_json::Value =
            serde_json::from_str(SIMPLE_JSON_STR).expect("parse simple.json");
        let mut cbor_buf = Vec::new();
        ciborium::into_writer(&value, &mut cbor_buf)
            .expect("CBOR serialization");
        temp_file_with(suffix, &cbor_buf)
    }

    #[test]
    fn cbor_via_stdin() {
        // Binary formats must work over stdin: input is read as raw bytes,
        // not UTF-8 text.
        let value: serde_json::Value =
            serde_json::from_str(SIMPLE_JSON_STR).expect("parse simple.json");
        let mut cbor_buf = Vec::new();
        ciborium::into_writer(&value, &mut cbor_buf)
            .expect("CBOR serialization");
        let output = query_stdin_output(
            &["-f", "cbor", "age", "--no-path", "--compact"],
            cbor_buf,
        );
        assert_eq!(output.trim(), json_reference("age").trim());
    }

    #[test]
    fn msgpack_via_stdin() {
        let value: serde_json::Value =
            serde_json::from_str(SIMPLE_JSON_STR).expect("parse simple.json");
        let msgpack_buf =
            rmp_serde::to_vec(&value).expect("MessagePack serialization");
        let output = query_stdin_output(
            &["-f", "msgpack", "name.first", "--no-path", "--compact"],
            msgpack_buf,
        );
        assert_eq!(output.trim(), json_reference("name.first").trim());
    }

    #[test]
    fn cbor_scalar_field() {
        let tmp = cbor_temp(".cbor");
        let output = query_output(&[
            "age",
            tmp.path().to_str().expect("temp path"),
            "--no-path",
            "--compact",
        ]);
        assert_eq!(output.trim(), json_reference("age").trim());
    }

    #[test]
    fn cbor_nested_field() {
        let tmp = cbor_temp(".cbor");
        let output = query_output(&[
            "name.first",
            tmp.path().to_str().expect("temp path"),
            "--no-path",
            "--compact",
        ]);
        assert_eq!(
            output.trim(),
            json_reference("name.first").trim(),
            "CBOR nested field should match JSON equivalent"
        );
    }

    #[test]
    fn cbor_explicit_format_flag() {
        let tmp = cbor_temp(".bin");
        let output = query_output(&[
            "-f",
            "cbor",
            "name.last",
            tmp.path().to_str().expect("temp path"),
            "--no-path",
            "--compact",
        ]);
        assert_eq!(output.trim(), json_reference("name.last").trim(),);
    }

    // ---------- MessagePack ----------

    /// Generate a `MessagePack` temp file from the canonical simple.json.
    fn msgpack_temp(suffix: &str) -> tempfile::NamedTempFile {
        let value: serde_json::Value =
            serde_json::from_str(SIMPLE_JSON_STR).expect("parse simple.json");
        let msgpack_buf =
            rmp_serde::to_vec(&value).expect("MessagePack serialization");
        temp_file_with(suffix, &msgpack_buf)
    }

    #[test]
    fn msgpack_scalar_field() {
        let tmp = msgpack_temp(".msgpack");
        let output = query_output(&[
            "age",
            tmp.path().to_str().expect("temp path"),
            "--no-path",
            "--compact",
        ]);
        assert_eq!(output.trim(), json_reference("age").trim());
    }

    #[test]
    fn msgpack_nested_field() {
        let tmp = msgpack_temp(".msgpack");
        let output = query_output(&[
            "name.first",
            tmp.path().to_str().expect("temp path"),
            "--no-path",
            "--compact",
        ]);
        assert_eq!(
            output.trim(),
            json_reference("name.first").trim(),
            "MessagePack nested field should match JSON equivalent"
        );
    }

    #[test]
    fn msgpack_explicit_format_flag() {
        let tmp = msgpack_temp(".bin");
        let output = query_output(&[
            "-f",
            "msgpack",
            "name.last",
            tmp.path().to_str().expect("temp path"),
            "--no-path",
            "--compact",
        ]);
        assert_eq!(output.trim(), json_reference("name.last").trim(),);
    }

    // ==============================================================================
    // Output format (--output / -o) tests
    // ==============================================================================

    #[test]
    fn output_json_is_default() {
        let default = query_stdin_output(
            &["name", "--no-path", "--compact"],
            r#"{"name": "Ada"}"#,
        );
        let explicit = query_stdin_output(
            &["-o", "json", "name", "--no-path", "--compact"],
            r#"{"name": "Ada"}"#,
        );
        assert_eq!(default, explicit);
    }

    #[test]
    fn output_jsonl_one_value_per_line() {
        let output = query_stdin_output(
            &["-o", "jsonl", "*", "--no-path"],
            r#"{"a": 1, "b": "two"}"#,
        );
        for line in output.lines() {
            serde_json::from_str::<Value>(line)
                .expect("each -o jsonl line must be valid JSON");
        }
        assert_eq!(output.lines().count(), 2);
    }

    #[test]
    fn output_yaml_scalar() {
        let output = query_stdin_output(
            &["-o", "yaml", "name", "--no-path"],
            r#"{"name": "Ada"}"#,
        );
        assert_eq!(output.trim(), "Ada");
    }

    #[test]
    fn output_yaml_object() {
        let output = query_stdin_output(
            &["-o", "yaml", "user", "--no-path"],
            r#"{"user": {"name": "Ada", "age": 30}}"#,
        );
        assert!(output.contains("name: Ada"));
        assert!(output.contains("age: 30"));
    }

    #[test]
    fn output_toml_object() {
        let output = query_stdin_output(
            &["-o", "toml", "server", "--no-path"],
            r#"{"server": {"host": "localhost", "port": 8080}}"#,
        );
        assert!(output.contains("host = \"localhost\""));
        assert!(output.contains("port = 8080"));
    }

    #[test]
    fn output_toml_rejects_non_table() {
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["-o", "toml", "name", "--no-path"])
            .write_stdin(r#"{"name": "Ada"}"#)
            .assert()
            .failure()
            .code(2);
        let stderr = String::from_utf8(assert.get_output().stderr.clone())
            .expect("Invalid UTF-8 output");
        assert!(
            stderr.contains("table"),
            "TOML non-table error should mention 'table', got: {stderr:?}"
        );
    }

    #[test]
    fn output_cbor_round_trip() {
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["-o", "cbor", "user", "--no-path"])
            .write_stdin(r#"{"user": {"name": "Ada", "age": 30}}"#)
            .assert()
            .success();
        let cbor_bytes = assert.get_output().stdout.clone();
        // No trailing newline in binary output.
        assert!(
            !cbor_bytes.ends_with(b"\n"),
            "binary CBOR output must not have trailing newline"
        );
        // Round-trip: decode CBOR back through jg.
        let output = query_stdin_output(
            &["-f", "cbor", "name", "--no-path", "--compact"],
            cbor_bytes,
        );
        assert_eq!(output.trim(), r#""Ada""#);
    }

    #[test]
    fn output_msgpack_round_trip() {
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["-o", "msgpack", "user", "--no-path"])
            .write_stdin(r#"{"user": {"name": "Ada", "age": 30}}"#)
            .assert()
            .success();
        let mp_bytes = assert.get_output().stdout.clone();
        assert!(
            !mp_bytes.ends_with(b"\n"),
            "binary MessagePack output must not have trailing newline"
        );
        let output = query_stdin_output(
            &["-f", "msgpack", "name", "--no-path", "--compact"],
            mp_bytes,
        );
        assert_eq!(output.trim(), r#""Ada""#);
    }

    #[test]
    fn output_binary_skips_path_header() {
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["-o", "cbor", "a", "--with-path"])
            .write_stdin(r#"{"a": 1}"#)
            .assert()
            .success();
        let bytes = assert.get_output().stdout.clone();
        assert!(
            !bytes.windows(2).any(|w| w == b"a:"),
            "binary output must not include path headers"
        );
    }

    // ---------- Negative / error cases ----------

    #[test]
    fn yaml_content_with_json_format_fails() {
        run_main(&["-f", "json", "age", SIMPLE_YAML_FILEPATH]).failure();
    }

    #[test]
    fn malformed_yaml_gives_error() {
        let tmp = temp_file_with(".yaml", b"{{invalid yaml");
        run_main(&["age", tmp.path().to_str().expect("temp path")]).failure();
    }

    #[test]
    fn malformed_toml_gives_error() {
        let tmp = temp_file_with(".toml", b"[invalid\ntoml");
        run_main(&["age", tmp.path().to_str().expect("temp path")]).failure();
    }

    #[test]
    fn invalid_cbor_gives_error() {
        let tmp = temp_file_with(".cbor", b"\xff\xfe\xfd");
        run_main(&["age", tmp.path().to_str().expect("temp path")]).failure();
    }

    #[test]
    fn invalid_msgpack_gives_error() {
        // 0x85 declares a fixmap with 5 entries, but provide no key/value
        // pairs -> rmp_serde will fail reading the truncated map.
        let tmp = temp_file_with(".msgpack", b"\x85");
        run_main(&["age", tmp.path().to_str().expect("temp path")]).failure();
    }

    #[test]
    fn count_suppresses_match_output() {
        let assert = run_main(&["age", SIMPLE_JSON_FILEPATH, "--count"])
            .success()
            .code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert!(!output.contains("32"), "--count should suppress match values");
    }

    #[test]
    fn count_outputs_labeled_number() {
        let assert = run_main(&["name", SIMPLE_JSON_FILEPATH, "--count"])
            .success()
            .code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert!(
            output.contains("Found matches:") && output.contains('1'),
            "Expected 'Found matches: 1', got: {output:?}"
        );
    }

    #[test]
    fn count_porcelain_outputs_bare_number() {
        let assert =
            run_main(&["name", SIMPLE_JSON_FILEPATH, "--count", "--porcelain"])
                .success()
                .code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert_eq!(output.trim(), "1");
    }

    #[test]
    fn depth_outputs_labeled_number_without_query() {
        let assert =
            run_main(&[SIMPLE_JSON_FILEPATH, "--depth"]).success().code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert!(
            output.contains("Depth:") && output.contains('3'),
            "Expected 'Depth: 3', got: {output:?}"
        );
    }

    #[test]
    fn depth_suppresses_match_output() {
        let assert =
            run_main(&[SIMPLE_JSON_FILEPATH, "--depth"]).success().code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert!(!output.contains("32"), "--depth should suppress match values");
        assert!(output.contains('3'), "--depth should still output depth");
    }

    #[test]
    fn depth_porcelain_outputs_bare_number() {
        let assert =
            run_main(&[SIMPLE_JSON_FILEPATH, "--depth", "--porcelain"])
                .success()
                .code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert_eq!(output.trim(), "3");
    }

    #[test]
    fn depth_reads_stdin_without_files() {
        let mut cmd =
            Command::cargo_bin("jg").expect("Failed to find main binary");
        let assert = cmd
            .args(["--depth", "--porcelain"])
            .write_stdin(r#"{"a": {"b": [1]}}"#)
            .assert()
            .success()
            .code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        assert_eq!(output.trim(), "4");
    }

    #[test]
    fn count_and_depth_are_mutually_exclusive() {
        run_main(&["age", SIMPLE_JSON_FILEPATH, "--count", "--depth"])
            .failure();
    }

    fn setup_fake_filesystem() -> TempDir {
        // tmp/
        // * bar/
        //      * {1-10}.json
        // * baz.json
        let tmp = tempfile::TempDir::new().expect("testing");
        let bar = tmp.path().join("bar");
        fs::create_dir(&bar).expect("create nested directory");
        for i in 1..=10 {
            let _ = fs::File::create(bar.join(format!("{i}.json")));
        }
        let _ = fs::File::create(tmp.path().join("baz.json"));
        tmp
    }

    #[test]
    fn files_option_doesnt_require_paths() {
        run_main(&["--files"]).success();
    }

    #[test]
    fn files_returns_all_nested_at_given_dir_path() {
        let tmp = setup_fake_filesystem();
        let dir = tmp.path().join("bar");
        let dir_str = dir.to_str().expect("setup");
        let cmd = run_main(&["--files", dir_str]).success().code(0);
        let mut output: HashSet<PathBuf> =
            String::from_utf8(cmd.get_output().stdout.clone())
                .expect("failed to get stdout")
                .lines()
                .map(PathBuf::from)
                .collect();
        for i in 1..=10 {
            let expected = dir.join(format!("{i}.json"));
            assert!(
                output.remove(&expected),
                "missing {i}.json in {output:#?}"
            );
        }
        assert!(
            output.is_empty(),
            "expected output exhausted, found remaining: {output:#?}"
        );
    }

    #[test]
    fn files_returns_all_files_with_no_path_args() {
        let tmp = setup_fake_filesystem();
        let cmd = run_main_from(&["--files"], tmp.path()).success().code(0);
        let mut output: HashSet<PathBuf> =
            String::from_utf8(cmd.get_output().stdout.clone())
                .expect("failed to get stdout")
                .lines()
                .map(PathBuf::from)
                .collect();
        for i in 1..=10 {
            let expected = PathBuf::from("bar").join(format!("{i}.json"));
            assert!(
                output.remove(&expected),
                "missing {} in {output:#?}",
                expected.display()
            );
        }
        assert!(
            output.remove(&PathBuf::from("baz.json")),
            "missing baz.json in {output:#?}"
        );
        assert!(
            output.is_empty(),
            "expected output exhausted, found remaining: {output:#?}"
        );
    }

    #[test]
    fn glob_filters_output_files() {
        let tmp = setup_fake_filesystem();
        let cmd =
            run_main_from(&["--glob", "bar/[1-5].json", "--files"], tmp.path())
                .success()
                .code(0);
        let mut output: HashSet<PathBuf> =
            String::from_utf8(cmd.get_output().stdout.clone())
                .expect("failed to get stdout")
                .lines()
                .map(PathBuf::from)
                .collect();
        for i in 1..=5 {
            let expected = PathBuf::from("bar").join(format!("{i}.json"));
            assert!(
                output.remove(&expected),
                "missing {i}.json in {output:#?}"
            );
        }
        assert!(
            output.is_empty(),
            "expected output exhausted, found remaining: {output:#?}"
        );
    }

    #[test]
    fn glob_filters_output_files_single_char_filename() {
        let tmp = setup_fake_filesystem();
        let cmd =
            run_main_from(&["--glob", "bar/?.json", "--files"], tmp.path())
                .success()
                .code(0);
        let mut output: HashSet<PathBuf> =
            String::from_utf8(cmd.get_output().stdout.clone())
                .expect("failed to get stdout")
                .lines()
                .map(PathBuf::from)
                .collect();
        for i in 1..=9 {
            let expected = PathBuf::from("bar").join(format!("{i}.json"));
            assert!(
                output.remove(&expected),
                "missing {i}.json in {output:#?}"
            );
        }
        assert!(
            output.is_empty(),
            "expected output exhausted, found remaining: {output:#?}"
        );
    }
}

#[test]
fn generate_completions_for_each_shell() {
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let assert = run_main(&["--generate", shell]).success().code(0);
        let output = String::from_utf8(assert.get_output().stdout.clone())
            .expect("Invalid UTF-8 output");
        // Fish spells long flags `-l glob`, the others `--glob`.
        assert!(output.contains("glob"), "{shell} completions lack --glob");
    }
}

#[test]
fn generate_man_writes_roff_to_stdout() {
    let assert = run_main(&["--generate", "man"]).success().code(0);
    let output = String::from_utf8(assert.get_output().stdout.clone())
        .expect("Invalid UTF-8 output");
    assert!(output.starts_with(".ie"), "not roff: {output:.40}");
    assert!(output.contains(".TH jg 1"), "missing man header");
}

#[test]
fn generate_takes_no_other_arguments() {
    run_main(&["--generate", "man", "--count"]).failure().code(2);
}

#[test]
fn generate_is_an_ordinary_query() {
    let mut cmd = Command::cargo_bin("jg").expect("Failed to find main binary");
    let assert = cmd
        .args(["generate", "--porcelain"])
        .write_stdin(r#"{"generate": 1}"#)
        .assert()
        .success()
        .code(0);
    let output = String::from_utf8(assert.get_output().stdout.clone())
        .expect("Invalid UTF-8 output");
    assert_eq!(output.trim(), "1");
}

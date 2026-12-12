//! Writing results: matched values (colored JSON or another output format),
//! file headings, counts and depths.

use std::io::{self, ErrorKind, Write};

use anyhow::{Context as _, Result};
use colored::Colorize;
use jsongrep::query::PathType;
use serde_json_borrow::Value;

use super::format::Format;

/// Whether any error in the chain is a broken pipe (the downstream consumer
/// of stdout has gone away), which is a signal to stop printing, not an
/// input-file failure.
#[must_use]
pub fn is_broken_pipe(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|io_err| io_err.kind() == ErrorKind::BrokenPipe)
    })
}

/// Available options for printing matches.
#[derive(Debug, Default)]
pub struct WriteOptions {
    /// Whether to pretty print the output.
    pub pretty: bool,
    /// Whether to include the file paths for matches.
    pub show_path: bool,
    /// Whether to print the raw output or auto-escape characters.
    pub raw: bool,
    /// Output format for results.
    pub output_format: Format,
}

/// Write a single query result (path header + colorized JSON value) to `writer`.
///
/// Returns `Ok(true)` when the result was written and the caller may keep
/// writing further results, and `Ok(false)` on a broken pipe (the downstream
/// consumer, e.g. `head` or `less`, has gone away), so the caller can stop
/// formatting the remaining results instead of writing into a dead pipe.
///
/// When `raw` is set, a matched value that is a string is written without
/// JSON quotes or escaping (like `jq -r`), so shell pipelines get the bare
/// text: `TOKEN=$(... | jg -r token)`. Non-string values are unaffected
/// (their JSON form is already their raw form).
///
/// # Errors
///
/// Returns an error if writing to `writer` fails for any reason other than a
/// broken pipe.
pub fn write_colored_result<W: Write>(
    writer: &mut W,
    value: &Value,
    path: &[PathType],
    options: &WriteOptions,
) -> anyhow::Result<bool> {
    let binary = options.output_format.is_binary();
    let result = (|| -> io::Result<()> {
        if !binary && options.show_path && !path.is_empty() {
            let mut header = String::new();
            for (i, part) in path.iter().enumerate() {
                if i > 0 {
                    header.push('.');
                }
                header.push_str(&part.to_string());
            }
            writeln!(writer, "{}:", header.bold().magenta())?;
        }
        if options.raw
            && let Value::Str(s) = value
        {
            write!(writer, "{s}")?;
        } else {
            write_value(writer, value, options)?;
        }
        if !binary {
            writeln!(writer)?;
        }
        Ok(())
    })();

    match result {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::BrokenPipe => Ok(false),
        Err(err) => Err(err).context("write colorized JSON to stdout"),
    }
}

/// Writes a single value with the given [`WriteOptions`].
fn write_value<W: Write>(
    writer: &mut W,
    value: &Value,
    options: &WriteOptions,
) -> io::Result<()> {
    match options.output_format {
        Format::Auto | Format::Json => {
            write_colored_json(writer, value, 0, options.pretty)
        }
        Format::Jsonl => {
            let s = serde_json::to_string(value)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
            write!(writer, "{s}")
        }
        #[cfg(feature = "yaml")]
        Format::Yaml => {
            let s = yaml_serde::to_string(value)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
            write!(writer, "{}", s.trim_end())
        }
        #[cfg(not(feature = "yaml"))]
        Format::Yaml => Err(io::Error::new(
            ErrorKind::Unsupported,
            "YAML support not enabled. Rebuild with --features yaml",
        )),
        #[cfg(feature = "toml")]
        Format::Toml => {
            let owned: serde_json::Value = serde_json::to_value(value)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
            if !owned.is_object() {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "TOML output requires a table (object) value; \
                     this match is a non-table type",
                ));
            }
            let s = toml::to_string(&owned)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
            write!(writer, "{}", s.trim_end())
        }
        #[cfg(not(feature = "toml"))]
        Format::Toml => Err(io::Error::new(
            ErrorKind::Unsupported,
            "TOML support not enabled. Rebuild with --features toml",
        )),
        #[cfg(feature = "cbor")]
        Format::Cbor => ciborium::into_writer(value, writer)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e)),
        #[cfg(not(feature = "cbor"))]
        Format::Cbor => Err(io::Error::new(
            ErrorKind::Unsupported,
            "CBOR support not enabled. Rebuild with --features cbor",
        )),
        #[cfg(feature = "msgpack")]
        Format::Msgpack => {
            let bytes = rmp_serde::to_vec(value)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
            writer.write_all(&bytes)
        }
        #[cfg(not(feature = "msgpack"))]
        Format::Msgpack => Err(io::Error::new(
            ErrorKind::Unsupported,
            "MessagePack support not enabled. Rebuild with --features msgpack",
        )),
    }
}

/// Recursively write a JSON value with syntax highlighting.
fn write_colored_json<W: Write>(
    writer: &mut W,
    value: &Value,
    indent: usize,
    pretty: bool,
) -> io::Result<()> {
    let next_indent = indent + 2;

    match value {
        Value::Null => write!(writer, "{}", "null".red().dimmed()),
        Value::Bool(b) => {
            write!(writer, "{}", b.to_string().yellow().bold())
        }
        Value::Number(n) => write!(writer, "{}", n.to_string().yellow()),
        Value::Str(s) => {
            // NOTE: Re-serialize to get proper JSON escaping and quoting.
            let quoted = serde_json::to_string(s.as_ref())
                .expect("string serialization cannot fail");
            write!(writer, "{}", quoted.green())
        }
        Value::Array(arr) => {
            write!(writer, "[")?;
            for (i, item) in arr.iter().enumerate() {
                if pretty {
                    writeln!(writer)?;
                    write!(writer, "{:width$}", "", width = next_indent)?;
                }
                write_colored_json(writer, item, next_indent, pretty)?;
                if i < arr.len() - 1 {
                    write!(writer, ",")?;
                }
            }
            if pretty && !arr.is_empty() {
                writeln!(writer)?;
                write!(writer, "{:width$}", "", width = indent)?;
            }
            write!(writer, "]")
        }
        Value::Object(obj) => {
            write!(writer, "{{")?;
            let len = obj.len();
            for (i, (key, val)) in obj.iter().enumerate() {
                if pretty {
                    writeln!(writer)?;
                    write!(writer, "{:width$}", "", width = next_indent)?;
                }
                // Key with quotes -> colored cyan.
                let quoted_key = serde_json::to_string(key)
                    .expect("key serialization cannot fail");
                write!(writer, "{}", quoted_key.cyan())?;
                if pretty {
                    write!(writer, ": ")?;
                } else {
                    write!(writer, ":")?;
                }
                write_colored_json(writer, val, next_indent, pretty)?;
                if i < len - 1 {
                    write!(writer, ",")?;
                }
            }
            if pretty && len > 0 {
                writeln!(writer)?;
                write!(writer, "{:width$}", "", width = indent)?;
            }
            write!(writer, "}}")
        }
    }
}

/// Flushes `writer`, treating a broken pipe as success: whoever read the
/// output has gone away, so there is nobody left to tell.
///
/// # Errors
///
/// Returns any other error from flushing.
pub fn flush_ignoring_broken_pipe<W: Write>(writer: &mut W) -> Result<()> {
    match writer.flush() {
        Err(err) if err.kind() != ErrorKind::BrokenPipe => Err(err.into()),
        _ => Ok(()),
    }
}

/// Writes the `--count` line for one input.
///
/// # Errors
///
/// Returns an error if writing fails.
pub fn write_count<W: Write>(
    writer: &mut W,
    name: &str,
    count: usize,
    multi: bool,
    porcelain: bool,
) -> Result<()> {
    write_number(writer, "Found matches:", name, count, multi, porcelain)
}

/// Writes the `--depth` line for one input.
///
/// # Errors
///
/// Returns an error if writing fails.
pub fn write_depth<W: Write>(
    writer: &mut W,
    name: &str,
    depth: usize,
    multi: bool,
    porcelain: bool,
) -> Result<()> {
    write_number(writer, "Depth:", name, depth, multi, porcelain)
}

/// Writes a number reported for one input: `name:number` with several
/// inputs (like `grep -c`), else `label number`, or the bare number with
/// `--porcelain`.
fn write_number<W: Write>(
    writer: &mut W,
    label: &str,
    name: &str,
    number: usize,
    multi: bool,
    porcelain: bool,
) -> Result<()> {
    if multi {
        let name =
            if porcelain { name.normal() } else { name.bold().magenta() };
        writeln!(writer, "{name}:{number}")?;
    } else if porcelain {
        writeln!(writer, "{number}")?;
    } else {
        writeln!(writer, "{} {number}", label.bold().blue())?;
    }
    Ok(())
}

/// Writes the heading that goes before an input's matches.
///
/// ripgrep-style headings: with several inputs, name the file once before
/// its matches, with a blank line between file blocks. `printed_block`
/// tracks whether a block has been written yet, and is updated.
///
/// # Errors
///
/// Returns an error if writing fails.
pub fn write_file_heading<W: Write>(
    writer: &mut W,
    name: &str,
    multi: bool,
    porcelain: bool,
    printed_block: &mut bool,
) -> Result<()> {
    if multi {
        if *printed_block {
            writeln!(writer)?;
        }
        let name = if porcelain { name.normal() } else { name.bold().green() };
        writeln!(writer, "{name}")?;
    }
    *printed_block = true;
    Ok(())
}

/// Writes the name of an input file, for `-l` and `--files`.
///
/// # Errors
///
/// Returns an error if writing fails.
pub fn write_file_name<W: Write>(writer: &mut W, name: &str) -> Result<()> {
    writeln!(writer, "{}", name.magenta())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A writer that always fails with the given [`ErrorKind`].
    struct FailingWriter(ErrorKind);

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(self.0))
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from(self.0))
        }
    }

    #[test]
    fn write_colored_result_returns_true_on_success() {
        let value: Value = serde_json::from_str("{\"a\": 1}").unwrap();
        let mut out = Vec::new();
        let keep_going = write_colored_result(
            &mut out,
            &value,
            &[],
            &WriteOptions { pretty: true, ..Default::default() },
        )
        .unwrap();
        assert!(keep_going);
        assert_ne!(out.len(), 0);
    }

    #[test]
    fn write_colored_result_signals_stop_on_broken_pipe() {
        let value: Value = serde_json::from_str("{\"a\": 1}").unwrap();
        let mut broken = FailingWriter(ErrorKind::BrokenPipe);
        let keep_going = write_colored_result(
            &mut broken,
            &value,
            &[],
            &WriteOptions { pretty: true, ..Default::default() },
        )
        .unwrap();
        assert!(!keep_going, "broken pipe should signal the caller to stop");
    }

    #[test]
    fn write_colored_result_propagates_other_errors() {
        let value: Value = serde_json::from_str("{\"a\": 1}").unwrap();
        let mut failing = FailingWriter(ErrorKind::PermissionDenied);
        let result = write_colored_result(
            &mut failing,
            &value,
            &[],
            &WriteOptions { pretty: true, ..Default::default() },
        );
        assert!(result.is_err(), "non-pipe IO errors should propagate");
    }
}

//! Searching inputs and reporting their matches.

use std::{
    fs::File,
    io::{self, BufRead, BufReader, ErrorKind, Write},
    ops::ControlFlow,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use jsongrep::query::{JSONPointer, QueryDFA};
use serde_json_borrow::Value;

use super::{
    format::Format,
    output::{self, WriteOptions},
    read,
};

/// Runs `search` on every input, in order, with grep's error policy: with
/// several inputs, an input that fails is reported on stderr and the rest
/// are still searched, and the run fails at the end; with one input, its
/// error is the run's error. A broken pipe (whoever reads stdout has gone
/// away) stops the run quietly.
///
/// `None` stands for standard input. `search` gets the writer, the input
/// and the name to report it by.
///
/// # Errors
///
/// Returns the single input's error, or an error naming how many of
/// several inputs failed, or an error from flushing `writer`.
pub fn for_each_input<W, F>(
    writer: &mut W,
    inputs: Vec<Option<PathBuf>>,
    mut search: F,
) -> Result<()>
where
    W: Write,
    F: FnMut(&mut W, Option<PathBuf>, &str) -> Result<()>,
{
    let multi = inputs.len() > 1;
    let mut failed = 0usize;
    for input in inputs {
        let name = input.as_deref().map_or_else(
            || "(standard input)".to_string(),
            |path| path.display().to_string(),
        );
        match search(writer, input, &name) {
            Ok(()) => {}
            Err(err) if output::is_broken_pipe(&err) => break,
            Err(err) if multi => {
                // Flush first so stdout and stderr interleave in input order.
                writer.flush().ok();
                eprintln!("jg: {name}: {err:#}");
                failed += 1;
            }
            Err(err) => return Err(err),
        }
    }
    output::flush_ignoring_broken_pipe(writer)?;
    if failed > 0 {
        anyhow::bail!("{failed} input file(s) could not be processed");
    }
    Ok(())
}

/// What `jg` reports about the matches in each input.
#[derive(Debug, Clone, Copy)]
pub enum Report {
    /// `-q`: nothing; stop at the first match.
    Quiet,
    /// `-l`: the input's name if it has a match; stop at the first one.
    FileNames,
    /// `--count`: the number of matches.
    Count,
    /// `-n`: nothing, but still search the whole input.
    Nothing,
    /// The matched values, after a heading naming the input when there are
    /// several.
    Values,
}

/// How each input's output is labeled.
#[derive(Debug, Clone, Copy)]
pub struct Labels {
    /// Whether there are several inputs, so that each is named.
    pub multi: bool,
    /// `--porcelain`: plain, machine-readable output.
    pub porcelain: bool,
}

/// Searches inputs with one query and reports their matches.
pub struct Searcher<'a> {
    /// The compiled query.
    pub dfa: &'a QueryDFA,
    /// The input format given on the command line, or [`Format::Auto`].
    pub format: Format,
    /// `-m`: the most matches reported per input.
    pub max_count: Option<usize>,
    /// What to report.
    pub report: Report,
    /// How to write matched values.
    pub write_options: WriteOptions,
    /// How each input's output is labelled.
    pub labels: Labels,
    /// Whether a block of matches has been written, so that the next one
    /// is preceded by a blank line.
    pub printed_block: bool,
    /// Whether any input had a match.
    pub matched: bool,
}

impl Searcher<'_> {
    /// Searches one input, named `name`, and writes its report to `out`.
    ///
    /// JSONL is searched one line at a time, so matches are written while a
    /// pipe is still open (`tail -f log.jsonl | jg ...`). A query that
    /// matches the top-level array itself needs the whole input.
    ///
    /// # Errors
    ///
    /// Returns an error if the input cannot be read or parsed, or if writing
    /// fails.
    pub fn search<W: Write>(
        &mut self,
        out: &mut W,
        input: Option<PathBuf>,
        name: &str,
    ) -> Result<()> {
        // `-m 0` can't match anything, so the input isn't opened, read or
        // parsed, and nothing is printed, as in grep and ripgrep.
        if self.max_count == Some(0) {
            return Ok(());
        }
        let dfa = self.dfa;
        let max_count = self.max_count;
        let format = Format::detect(input.as_deref(), self.format);
        let mut input_report = InputReport { searcher: self, name, found: 0 };

        if matches!(format, Format::Jsonl)
            && !dfa.is_accepting_state(dfa.start_state)
        {
            let mut reader = open_buffered(input.as_deref())?;
            read::for_each_jsonl_match(&mut reader, dfa, out, |out, ptr| {
                input_report.on_match(out, &ptr)
            })?;
        } else {
            read::with_json(input, format, |json| {
                // `-m` applies to each input, so the limit resets for each.
                let matches = max_count.map_or_else(
                    || dfa.find(json),
                    |limit| dfa.find_limited(json, limit),
                );
                for ptr in &matches {
                    if input_report.on_match(out, ptr)?.is_break() {
                        break;
                    }
                }
                Ok(())
            })?;
        }
        input_report.finish(out)
    }
}

/// The report on one input, written as its matches are found.
struct InputReport<'s, 'a> {
    /// The searcher, with the options and the state shared by all inputs.
    searcher: &'s mut Searcher<'a>,
    /// The name to report the input by.
    name: &'s str,
    /// How many matches have been found so far.
    found: usize,
}

impl InputReport<'_, '_> {
    /// Reports a match, returning whether to keep searching this input.
    fn on_match<W: Write>(
        &mut self,
        out: &mut W,
        ptr: &JSONPointer<'_>,
    ) -> Result<ControlFlow<()>> {
        let searcher = &mut *self.searcher;
        self.found += 1;
        searcher.matched = true;
        match searcher.report {
            Report::Quiet => return Ok(ControlFlow::Break(())),
            Report::FileNames => {
                output::write_file_name(out, self.name)?;
                return Ok(ControlFlow::Break(()));
            }
            Report::Count | Report::Nothing => {}
            Report::Values => {
                if self.found == 1 {
                    output::write_file_heading(
                        out,
                        self.name,
                        searcher.labels.multi,
                        searcher.labels.porcelain,
                        &mut searcher.printed_block,
                    )?;
                }
                let open = output::write_colored_result(
                    out,
                    ptr.value,
                    &ptr.path,
                    &searcher.write_options,
                )?;
                if !open {
                    return Err(io::Error::from(ErrorKind::BrokenPipe).into());
                }
            }
        }
        Ok(if searcher.max_count.is_some_and(|max| self.found >= max) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        })
    }

    /// Writes what is reported once the input has been searched.
    fn finish<W: Write>(self, out: &mut W) -> Result<()> {
        if matches!(self.searcher.report, Report::Count) {
            output::write_count(
                out,
                self.name,
                self.found,
                self.searcher.labels.multi,
                self.searcher.labels.porcelain,
            )?;
        }
        Ok(())
    }
}

/// Opens `path` for buffered reading, or locks standard input, which is
/// buffered already, for `None`.
fn open_buffered(path: Option<&Path>) -> Result<Box<dyn BufRead>> {
    Ok(match path {
        None => Box::new(io::stdin().lock()),
        Some(path) => {
            Box::new(BufReader::new(File::open(path).with_context(|| {
                format!("Failed to open file {}", path.display())
            })?))
        }
    })
}

/// `--depth`: writes the depth of each input.
///
/// # Errors
///
/// See [`for_each_input`].
pub fn write_depths<W: Write>(
    writer: &mut W,
    inputs: Vec<PathBuf>,
    format: Format,
    porcelain: bool,
) -> Result<()> {
    let multi = inputs.len() > 1;
    let inputs = inputs.into_iter().map(Some).collect();
    for_each_input(writer, inputs, |out, input, name| {
        let format = Format::detect(input.as_deref(), format);
        read::with_json(input, format, |json| {
            output::write_depth(out, name, depth(json), multi, porcelain)
        })
    })
}

/// Returns the depth of the JSON value.
fn depth(json: &Value) -> usize {
    match json {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Str(_) => 1,
        Value::Array(arr) => 1 + arr.iter().map(depth).max().unwrap_or(0),
        Value::Object(map) => 1 + map.values().map(depth).max().unwrap_or(0),
    }
}

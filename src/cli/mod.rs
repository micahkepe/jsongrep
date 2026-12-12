//! The `jg` binary: command-line arguments, finding and reading inputs,
//! searching them and writing the results.

mod args;
mod format;
mod generate;
mod inputs;
mod output;
mod read;
mod search;

use std::io::{BufWriter, IsTerminal as _, Write, stdout};

use anyhow::{Context as _, Result};
use jsongrep::query::{Query, QueryDFA};

pub use args::Args;
use args::{Commands, Mode};
use output::WriteOptions;
use search::{Labels, Searcher};

/// Runs `jg` with its parsed arguments.
///
/// Returns whether the run "matched": `true` for at least one query match
/// and for the commands that do not search (`generate`, `--files`,
/// `--depth`), `false` for a search that found nothing.
///
/// # Errors
///
/// Returns an error if the arguments are invalid, if an input cannot be
/// read, or if writing the output fails.
pub fn run(mut args: Args) -> Result<bool> {
    // Porcelain means machine-parseable: force colors off (regardless of
    // TTY detection) and one JSON value per line, so consumers can rely on
    // the output shape.
    if args.porcelain {
        colored::control::set_override(false);
        args.compact = true;
    }

    if let Some(Commands::Generate(command)) = args.command.take() {
        generate::run(command)?;
        return Ok(true);
    }

    let mode = args.take_mode()?;
    let inputs = inputs::resolve(
        std::mem::take(&mut args.inputs),
        args.glob.as_deref(),
        matches!(mode, Mode::ListFiles),
    )?;

    // A single, locked stdout handle, so output is never interleaved. Path
    // headers follow ripgrep: shown in terminals, hidden when piped, with
    // explicit overrides.
    let stdout = stdout().lock();
    let show_path = args.with_path || (!args.no_path && stdout.is_terminal());
    let mut writer = BufWriter::new(stdout);

    match mode {
        Mode::ListFiles => {
            list_files(&mut writer, &inputs)?;
            Ok(true)
        }
        Mode::Depth => {
            // TODO: `--depth` without files should read standard input.
            if inputs.is_empty() {
                anyhow::bail!("Query string required unless using subcommand");
            }
            search::write_depths(
                &mut writer,
                inputs,
                args.format,
                args.porcelain,
            )?;
            Ok(true)
        }
        Mode::Search(raw_query) => {
            let query: Query = if args.fixed_string {
                // `-F`: the query is a literal field name, searched for at any
                // depth, equivalent to `(* | [*])*."<literal>"`.
                Query::recursive_depth_fixed_string(raw_query)
            } else {
                raw_query.parse().context("Failed to parse query")?
            };
            let dfa = QueryDFA::builder()
                .ignore_case(args.ignore_case)
                .build_from_query(&query)?;

            let mut searcher = Searcher {
                dfa: &dfa,
                format: args.format,
                max_count: args.max_count,
                report: args.report(),
                write_options: WriteOptions {
                    pretty: !args.compact,
                    show_path,
                    raw: args.raw_output,
                    output_format: args.output,
                },
                labels: Labels {
                    multi: inputs.len() > 1,
                    porcelain: args.porcelain,
                },
                printed_block: false,
                matched: false,
            };
            let inputs = if inputs.is_empty() {
                vec![None]
            } else {
                inputs.into_iter().map(Some).collect()
            };
            search::for_each_input(&mut writer, inputs, |out, input, name| {
                searcher.search(out, input, name)
            })?;
            Ok(searcher.matched)
        }
    }
}

/// `--files`: writes the name of each file that would be searched.
fn list_files<W: Write>(
    writer: &mut W,
    files: &[std::path::PathBuf],
) -> Result<()> {
    for file in files {
        let written =
            output::write_file_name(writer, &file.display().to_string());
        match written {
            Err(err) if output::is_broken_pipe(&err) => return Ok(()),
            other => other?,
        }
    }
    output::flush_ignoring_broken_pipe(writer)
}

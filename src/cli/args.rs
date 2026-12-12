//! Command-line arguments, and what they ask `jg` to do.

use std::{ffi::OsString, path::PathBuf};

use anyhow::Result;
use clap::{
    ArgAction, Parser, Subcommand,
    builder::{
        Styles,
        styling::{AnsiColor, Effects},
    },
};

use super::{format::Format, search::Report};

// Colors!
const STYLES: Styles = Styles::styled()
    .header(AnsiColor::Green.on_default().effects(Effects::BOLD))
    .usage(AnsiColor::Green.on_default().effects(Effects::BOLD))
    .literal(AnsiColor::Cyan.on_default().effects(Effects::BOLD))
    .placeholder(AnsiColor::Cyan.on_default())
    .error(AnsiColor::Red.on_default().effects(Effects::BOLD))
    .valid(AnsiColor::Cyan.on_default().effects(Effects::BOLD))
    .invalid(AnsiColor::Yellow.on_default().effects(Effects::BOLD));

/// Query an input JSON document against a jsongrep query.
#[derive(Parser)]
#[command(
    name = "jg",
    version,
    about,
    arg_required_else_help = true,
    long_about = None,
    styles = STYLES,
    disable_help_subcommand = true,
    override_usage = "jg [OPTIONS] <QUERY> [FILE]...
       jg [OPTIONS] --files [PATH]...
       jg [OPTIONS] --depth [FILE]...
       jg generate <COMMAND>"
)]
#[expect(clippy::struct_excessive_bools, reason = "CLI flags.")]
pub struct Args {
    /// Optional subcommands.
    #[command(subcommand)]
    pub command: Option<Commands>,
    /// The query string (e.g., "**.name"), then the files to search (STDIN
    /// if none).
    ///
    /// With multiple files, the query is
    /// compiled once and run against each file, with a file heading before
    /// each file's matches. With --files or --depth there is no query
    /// string: every argument is a path.
    #[arg(value_name = "QUERY] [FILE")]
    pub positionals: Vec<OsString>,
    /// Include or exclude files and directories for searching that match the given glob.
    ///
    /// Does not filter explicitly named files, only directory entries.
    #[arg(short = 'g', long)]
    pub glob: Option<String>,
    /// Prints the files that will be searched.
    #[arg(long,
        action = ArgAction::SetTrue,
        conflicts_with_all = ["count", "depth", "no_display"]
    )]
    pub files: bool,
    /// Print only the names of files containing at least one match
    /// (like `grep -l`).
    #[arg(
        short = 'l',
        long,
        action = ArgAction::SetTrue,
        conflicts_with_all = ["count", "depth", "no_display"]
    )]
    pub files_with_matches: bool,
    /// Case insensitive search.
    #[arg(short, long, action = ArgAction::SetTrue)]
    pub ignore_case: bool,
    /// Do not pretty-print JSON output (ignored for non-JSON output formats).
    #[arg(long, action = ArgAction::SetTrue)]
    pub compact: bool,
    /// Print matched strings without JSON quotes or escaping (like `jq -r`).
    ///
    /// Useful in shell pipelines: `TOKEN=$(... | jg -r token)`. Non-string
    /// values print as JSON, unchanged.
    #[arg(short = 'r', long, action = ArgAction::SetTrue)]
    pub raw_output: bool,
    /// Display count of number of matches.
    #[arg(long, action = ArgAction::SetTrue, conflicts_with = "depth")]
    pub count: bool,
    /// Display depth of the input document.
    #[arg(long, action = ArgAction::SetTrue, conflicts_with = "count")]
    pub depth: bool,
    /// Machine-readable output: strip labels and colors, print one JSON
    /// value per line (implies --compact).
    #[arg(long, action = ArgAction::SetTrue)]
    pub porcelain: bool,
    /// Do not display matched JSON values.
    #[arg(short, long, action = ArgAction::SetTrue)]
    pub no_display: bool,
    /// Treat the query as a literal field name and search at any depth.
    ///
    /// Searches for the field at any depth, equivalent to `(* | [*])*."<query>"`.
    #[arg(short = 'F', long, action = ArgAction::SetTrue)]
    pub fixed_string: bool,
    /// Stop searching after NUM matches per input file.
    ///
    /// The limit applies to each input separately: with multiple files,
    /// every file yields up to NUM matches. Each document's traversal
    /// terminates as soon as its limit is reached, so `--max-count 1` on a
    /// large document only pays for the work up to the first match.
    #[arg(short = 'm', long, value_name = "NUM", conflicts_with = "depth")]
    pub max_count: Option<usize>,
    /// Always print the path header, even when output is piped.
    #[arg(long, action = ArgAction::SetTrue, conflicts_with = "no_path")]
    pub with_path: bool,
    /// Never print the path header, even in a terminal.
    #[arg(long, action = ArgAction::SetTrue, conflicts_with = "with_path")]
    pub no_path: bool,
    /// Quiet: write nothing to stdout; communicate via the exit status
    /// only (errors still print to stderr).
    #[arg(
        short = 'q',
        long,
        action = ArgAction::SetTrue,
        conflicts_with_all = ["count", "depth"]
    )]
    pub quiet: bool,
    /// Input format (auto-detects from file extension if omitted).
    #[arg(short = 'f', long, default_value = "auto")]
    pub format: Format,
    /// Output format (auto-detects from file extension if omitted).
    #[arg(short = 'o', long, default_value = "auto")]
    pub output: Format,
}

/// Available subcommands for `jg`.
#[derive(Subcommand)]
pub enum Commands {
    #[command(subcommand)]
    /// Generate additional documentation and/or completions.
    Generate(GenerateCommand),
}

/// Generate shell completions and man page.
#[derive(Subcommand)]
pub enum GenerateCommand {
    /// Generate shell completions for the given shell to stdout.
    Shell { shell: clap_complete::Shell },
    /// Generate a man page for jg to output directory if specified, else
    /// the current directory.
    Man {
        /// The output directory to write the man pages.
        #[clap(short, long)]
        output_dir: Option<PathBuf>,
    },
}

/// What a run of `jg` does with its inputs.
pub enum Mode {
    /// `--files`: list the files that would be searched.
    ListFiles,
    /// `--depth`: report the depth of each input.
    Depth,
    /// Search the inputs for the matches of this query string.
    Search(String),
}

impl Args {
    /// Decides what this run does, and takes the paths it was given.
    ///
    /// The positional arguments are a query string followed by paths, except
    /// with `--files` and `--depth`, which take no query string.
    ///
    /// # Errors
    ///
    /// Returns an error when a search has no query string, or one that is
    /// not valid UTF-8.
    pub fn take_mode(&mut self) -> Result<(Mode, Vec<PathBuf>)> {
        let mut args = std::mem::take(&mut self.positionals).into_iter();
        let mode = if self.files {
            Mode::ListFiles
        } else if self.depth {
            Mode::Depth
        } else {
            let query = args.next().ok_or_else(|| {
                anyhow::anyhow!("Query string required unless using subcommand")
            })?;
            let query = query.into_string().map_err(|query| {
                anyhow::anyhow!(
                    "Query string is not valid UTF-8: {}",
                    query.display()
                )
            })?;
            Mode::Search(query)
        };
        Ok((mode, args.map(PathBuf::from).collect()))
    }

    /// What to report about each input's matches. `-q` wins over `-l`,
    /// which wins over `--count`, which (like `-n`) hides the values.
    #[must_use]
    pub const fn report(&self) -> Report {
        if self.quiet {
            Report::Quiet
        } else if self.files_with_matches {
            Report::FileNames
        } else if self.count {
            Report::Count
        } else if self.no_display {
            Report::Nothing
        } else {
            Report::Values
        }
    }
}

//! `--generate`: the man page and shell completions.

use std::io::{self, Write};

use anyhow::Result;
use clap::CommandFactory as _;
use clap_complete::Shell;

use super::args::{Args, Generate, USAGE};

/// Writes what `kind` names to `writer`.
///
/// # Errors
///
/// Returns an error if writing fails.
pub fn write<W: Write>(kind: Generate, writer: &mut W) -> io::Result<()> {
    let mut cmd = Args::command();
    let shell = match kind {
        Generate::Man => return write_man(cmd, writer),
        Generate::Bash => Shell::Bash,
        Generate::Zsh => Shell::Zsh,
        Generate::Fish => Shell::Fish,
        Generate::Powershell => Shell::PowerShell,
        Generate::Elvish => Shell::Elvish,
    };
    clap_complete::generate(shell, &mut cmd, "jg", writer);
    Ok(())
}

/// Writes the man page, with the forms of [`USAGE`] as its SYNOPSIS:
/// `clap_mangen` would list every flag on one line instead.
fn write_man<W: Write>(cmd: clap::Command, writer: &mut W) -> io::Result<()> {
    // The section runs from its heading to the next one.
    const HEADING: &str = ".SH SYNOPSIS\n";
    let mut page = Vec::new();
    clap_mangen::Man::new(cmd).render(&mut page)?;
    let page = String::from_utf8(page).map_err(io::Error::other)?;
    let synopsis = USAGE
        .lines()
        .map(|line| line.trim().replace('-', r"\-"))
        .collect::<Vec<_>>()
        .join("\n.br\n");
    let Some(start) = page.find(HEADING).map(|i| i + HEADING.len()) else {
        return writer.write_all(page.as_bytes());
    };
    let end = page[start..].find("\n.SH ").map_or(page.len(), |i| start + i);
    write!(writer, "{}{synopsis}{}", &page[..start], &page[end..])
}

/// Runs `jg --generate`, writing to stdout. A reader that stops early (a
/// broken pipe) is not an error.
///
/// # Errors
///
/// Returns an error if writing to stdout fails.
pub fn run(kind: Generate) -> Result<()> {
    // Rendered in memory first: clap_complete panics on a failed write.
    let mut buf = Vec::new();
    write(kind, &mut buf)?;
    let mut stdout = io::stdout().lock();
    match stdout.write_all(&buf).and_then(|()| stdout.flush()) {
        Err(err) if err.kind() != io::ErrorKind::BrokenPipe => Err(err.into()),
        _ => Ok(()),
    }
}

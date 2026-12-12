//! Finding the files to search.

use std::{
    collections::HashSet,
    io::{self, IsTerminal as _},
    path::PathBuf,
};

use anyhow::Result;
use globset::Glob;
use ignore::WalkBuilder;

/// Expands the paths given on the command line into the files to search.
///
/// With no paths, the current directory is searched when `listing` files,
/// when a `glob` is given, or when standard input is a terminal (so there is
/// nothing to read from it); otherwise standard input is read, signalled by
/// an empty list.
///
/// Files named explicitly come first, then paths that are neither files nor
/// directories (so that opening them reports an error), then the files
/// found by walking each directory, honoring ignore files. `glob` filters
/// only the files found by walking, never the ones named explicitly.
///
/// # Errors
///
/// Returns an error if `glob` is not a valid glob.
pub fn resolve(
    mut paths: Vec<PathBuf>,
    glob: Option<&str>,
    listing: bool,
) -> Result<Vec<PathBuf>> {
    if paths.is_empty()
        && (listing || glob.is_some() || io::stdin().is_terminal())
    {
        paths.push(PathBuf::from("."));
    }

    let mut explicit_files = Vec::new();
    let mut dirs = Vec::new();
    let mut other = Vec::new();
    for path in paths {
        if path.is_file() {
            explicit_files.push(path);
        } else if path.is_dir() {
            dirs.push(path);
        } else {
            other.push(path);
        }
    }
    let explicit_set: HashSet<_> = explicit_files.iter().cloned().collect();

    let mut files: Vec<PathBuf> = explicit_files
        .into_iter()
        .chain(other)
        .chain(dirs.iter().flat_map(|dir| {
            WalkBuilder::new(dir)
                .build()
                .filter_map(Result::ok)
                .map(ignore::DirEntry::into_path)
                .filter(|path| path.is_file())
                .map(|path| {
                    path.strip_prefix("./").map(PathBuf::from).unwrap_or(path)
                })
        }))
        .collect();

    if let Some(pattern) = glob {
        let matcher = Glob::new(pattern)?.compile_matcher();
        files.retain(|path| {
            explicit_set.contains(path) || matcher.is_match(path)
        });
    }
    Ok(files)
}

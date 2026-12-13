//! Demonstrates the full library flow: parse a query string, build a DFA, and
//! search a JSON document for matching paths.
//!
//! Run with:
//!
//! ```
//! cargo run --example parse_and_query
//! ```

use std::io::{self, BufWriter, Write};

use jsongrep::{
    Value,
    query::{JSONPointer, Query, QueryDFA},
};

/// Writes each match as its dotted path followed by its value as JSON.
fn print_matches<W: Write>(
    writer: &mut W,
    results: &[JSONPointer<'_>],
) -> io::Result<()> {
    for result in results {
        let path: Vec<String> =
            result.path.iter().map(ToString::to_string).collect();
        let value = serde_json::to_string(result.value)?;
        writeln!(writer, "{}: {value}", path.join("."))?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let input = r#"{
        "users": [
            { "name": "Alice", "role": "admin" },
            { "name": "Bob",   "role": "viewer" }
        ]
    }"#;

    let json: Value = serde_json::from_str(input).expect("valid JSON");
    let mut writer = BufWriter::new(io::stdout().lock());

    // =========================================================================
    // Simple: one-liner with jsongrep::grep
    // =========================================================================

    writer.write_all(b"users[*].name results (via grep):\n")?;
    let results = jsongrep::grep(&json, "users[*].name").expect("valid query");

    print_matches(&mut writer, &results)?;
    writer.write_all(b"\n")?;

    // =========================================================================
    // Reusable: compile DFA once, run against multiple documents
    // =========================================================================

    let dfa = QueryDFA::new("name").expect("valid query syntax");

    let docs = [
        r#"{"name": "Alice", "age": 30}"#,
        r#"{"name": "Bob", "age": 25}"#,
        r#"{"name": "Charlie", "age": 35}"#,
    ];

    writer.write_all(b"Reusing compiled query across 3 documents:\n")?;
    for doc in &docs {
        let json: Value = serde_json::from_str(doc).expect("valid JSON");
        let results = dfa.find(&json);
        print_matches(&mut writer, &results)?;
    }
    writer.write_all(b"\n")?;

    // =========================================================================
    // Explicit: parse to AST first, then build DFA
    //
    // Useful when you need to inspect or transform the query before execution.
    // =========================================================================

    let query: Query = "users[*].*".parse().expect("valid query syntax");
    let dfa = QueryDFA::builder()
        .build_from_query(&query)
        .expect("query within the state budget");
    let results = dfa.find(&json);

    writer.write_all(b"users[*].* results (via AST):\n")?;
    print_matches(&mut writer, &results)?;

    Ok(())
}

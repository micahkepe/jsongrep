//! Tests for DFAs compiled from several queries with
//! `QueryDFABuilder::build_many`.
//!
//! Expected results come from the single-query engine: the matches of a
//! DFA built from `q0, q1, ...` must be those of the union query
//! `(q0) | (q1) | ...`, in the same order, and query `i` is reported for a
//! match exactly when `q_i` on its own matches a value at the same path.

use jsongrep::{
    Value,
    query::{JSONPointer, PathType, Query, QueryDFA, QueryMatch},
};

/// Parses a JSON document into the borrowed value type the engine uses.
fn doc(s: &str) -> Value<'_> {
    serde_json::from_str(s).expect("test document must be valid JSON")
}

/// Renders a path the way the CLI path header does, e.g. `users.[0].name`.
fn path_str(path: &[PathType]) -> String {
    path.iter().map(ToString::to_string).collect::<Vec<_>>().join(".")
}

/// `(path, queries)` pairs of the matches, for readable asserts.
fn summary(matches: &[QueryMatch<'_, '_>]) -> Vec<(String, Vec<usize>)> {
    matches
        .iter()
        .map(|m| (path_str(&m.pointer.path), m.queries.to_vec()))
        .collect()
}

/// Owned `(path, queries)` pairs from literals.
fn pairs(pairs: &[(&str, &[usize])]) -> Vec<(String, Vec<usize>)> {
    pairs.iter().map(|(p, q)| ((*p).to_string(), q.to_vec())).collect()
}

/// Compiles several queries into one DFA, or panics.
fn many(queries: &[&str]) -> QueryDFA {
    QueryDFA::builder()
        .build_many(queries)
        .unwrap_or_else(|e| panic!("queries {queries:?} must compile: {e}"))
}

/// Matches of one query on its own.
fn single<'a>(query: &str, json: &'a Value<'a>) -> Vec<JSONPointer<'a>> {
    QueryDFA::new(query).expect("reference query must compile").find(json)
}

/// The expected `(path, queries)` pairs, from the single-query engine only.
fn reference(queries: &[&str], json: &Value<'_>) -> Vec<(String, Vec<usize>)> {
    let union = queries
        .iter()
        .map(|q| format!("({q})"))
        .collect::<Vec<_>>()
        .join(" | ");
    let singles: Vec<_> = queries.iter().map(|q| single(q, json)).collect();
    single(&union, json)
        .iter()
        .map(|pointer| {
            let matched = (0..queries.len())
                .filter(|&i| singles[i].iter().any(|p| p.path == pointer.path))
                .collect();
            (path_str(&pointer.path), matched)
        })
        .collect()
}

/// Checks `find`, `find_limited`, `find_with_queries` and
/// `find_with_queries_limited` against the single-query engine.
fn assert_agrees_with_single_queries(queries: &[&str], json: &Value<'_>) {
    let dfa = many(queries);
    let expected = reference(queries, json);
    let found = dfa.find_with_queries(json);
    assert_eq!(summary(&found), expected, "queries {queries:?}");

    let paths: Vec<_> = dfa.find(json).into_iter().map(|p| p.path).collect();
    let expected_paths: Vec<_> =
        found.iter().map(|m| m.pointer.path.clone()).collect();
    assert_eq!(paths, expected_paths, "find for {queries:?}");

    for limit in 0..=expected.len() + 1 {
        let prefix = &expected[..limit.min(expected.len())];
        assert_eq!(
            summary(&dfa.find_with_queries_limited(json, limit)),
            prefix,
            "find_with_queries_limited({limit}) for {queries:?}"
        );
        assert_eq!(
            dfa.find_limited(json, limit).len(),
            prefix.len(),
            "find_limited({limit}) for {queries:?}"
        );
    }
}

const USERS: &str = r#"{"users":[{"name":"Ada","age":36},{"name":"Bob"}]}"#;

#[test]
fn each_value_is_reported_once_with_every_matching_query() {
    let json = doc(USERS);
    let dfa = many(&["users[*].name", "users[*].*", "nowhere"]);
    let found = dfa.find_with_queries(&json);
    assert_eq!(
        summary(&found),
        pairs(&[
            ("users.[0].name", &[0, 1]),
            ("users.[0].age", &[1]),
            ("users.[1].name", &[0, 1]),
        ])
    );
    assert_eq!(found[0].pointer.value.to_string(), r#""Ada""#);
}

#[test]
fn matches_follow_document_order_not_query_order() {
    let json = doc(r#"{"first":1,"second":2,"third":3}"#);
    let dfa = many(&["third", "second", "first"]);
    let found = dfa.find_with_queries(&json);
    assert_eq!(
        summary(&found),
        pairs(&[("first", &[2]), ("second", &[1]), ("third", &[0])])
    );
}

#[test]
fn results_agree_with_single_queries() {
    let cases: &[(&[&str], &str)] = &[
        (
            &["x", "b.*", "a[*]", "(* | [*])*.x"],
            r#"{"b":{"x":1,"a":2},"a":[3,{"x":4}],"x":5}"#,
        ),
        (
            &["xs[0:2]", "xs[1:4]", "xs[*]", "xs[3]"],
            r#"{"xs":[10,11,12,13,14]}"#,
        ),
        (
            &["a?.b", "b", "c.a?.b", "(a | c).*"],
            r#"{"a":{"b":1},"b":2,"c":{"a":{"b":3}}}"#,
        ),
        (
            &["(* | [*])*.a", "a", "a.a", "b[*].a", "*", "(* | [*])*", "b[1]"],
            r#"{"a":{"a":{"a":1}},"b":[{"a":2},{"a":3}]}"#,
        ),
        (
            &["(* | [*])*.name", "kids[*].name"],
            r#"{"name":"r","kids":[{"name":"k1"}]}"#,
        ),
        (&["zzz", "a", "b[7]"], r#"{"a":1,"b":[1,2]}"#),
        (&["a", "a"], r#"{"a":1,"b":2}"#),
    ];
    for (queries, text) in cases {
        assert_agrees_with_single_queries(queries, &doc(text));
    }
}

#[test]
fn identical_queries_are_both_reported() {
    let json = doc(r#"{"a":1,"b":2}"#);
    let dfa = many(&["a", "a"]);
    let found = dfa.find_with_queries(&json);
    assert_eq!(summary(&found), pairs(&[("a", &[0, 1])]));
}

#[test]
fn empty_query_matches_the_root_for_its_index() {
    let json = doc(r#"{"a":1}"#);
    let dfa = many(&["a", ""]);
    let found = dfa.find_with_queries(&json);
    assert_eq!(summary(&found), pairs(&[("", &[1]), ("a", &[0])]));
}

#[test]
fn query_indices_above_nine_keep_numeric_order() {
    let keys: Vec<String> = (0..12).map(|i| format!("k{i}")).collect();
    let body = keys
        .iter()
        .enumerate()
        .map(|(i, k)| format!("\"{k}\":{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let text = format!("{{{body}}}");
    let json = doc(&text);
    let mut queries = keys;
    queries.push("*".to_string());
    queries.push("k10".to_string());
    let dfa = QueryDFA::builder().build_many(&queries).expect("compile");
    let found = dfa.find_with_queries(&json);
    assert_eq!(found.len(), 12);
    for (i, m) in found.iter().enumerate() {
        let expected: &[usize] = if i == 10 { &[10, 12, 13] } else { &[i, 12] };
        assert_eq!(m.queries, expected, "value k{i}");
    }
}

#[test]
fn single_query_dfa_reports_query_zero() {
    let json = doc(USERS);
    let dfa = QueryDFA::new("users[*].name").expect("compile");
    assert_eq!(dfa.num_queries, 1);
    assert_eq!(
        summary(&dfa.find_with_queries(&json)),
        pairs(&[("users.[0].name", &[0]), ("users.[1].name", &[0])])
    );
    let root = QueryDFA::new("").expect("compile");
    assert_eq!(summary(&root.find_with_queries(&json)), pairs(&[("", &[0])]));
}

#[test]
fn one_query_compiles_to_the_same_dfa_either_way() {
    for query in ["users[*].name", "(* | [*])*.a", "a?.b[1:3]", "", "x | y.*"] {
        let alone = QueryDFA::new(query).expect("compile");
        let listed = many(&[query]);
        assert_eq!(alone.num_states, listed.num_states, "{query:?}");
        assert_eq!(alone.transitions, listed.transitions, "{query:?}");
        assert_eq!(alone.is_accepting, listed.is_accepting, "{query:?}");
    }
}

#[test]
fn empty_list_matches_nothing() {
    let json = doc(USERS);
    let dfa = QueryDFA::builder().build_many::<&str>(&[]).expect("compile");
    assert_eq!(dfa.num_queries, 0);
    assert_eq!(dfa.find(&json), []);
    assert_eq!(dfa.find_with_queries(&json), []);
}

#[test]
fn ignore_case_applies_to_every_query() {
    let json = doc(r#"{"Name":"Ada","AGE":36}"#);
    let dfa = QueryDFA::builder()
        .ignore_case(true)
        .build_many(&["name", "age"])
        .expect("compile");
    assert_eq!(
        summary(&dfa.find_with_queries(&json)),
        pairs(&[("Name", &[0]), ("AGE", &[1])])
    );
}

#[test]
fn state_budget_applies_to_the_combined_dfa() {
    let queries = ["a.b", "c.d", "e.f"];
    let needed = many(&queries).num_states;
    assert!(
        QueryDFA::builder().max_states(needed).build_many(&queries).is_ok()
    );
    assert!(
        QueryDFA::builder()
            .max_states(needed - 1)
            .build_many(&queries)
            .is_err()
    );
    // Each query on its own fits in fewer states than the combined DFA.
    for query in queries {
        assert!(QueryDFA::new(query).expect("compile").num_states < needed);
    }
}

#[test]
fn unparsable_query_anywhere_in_the_list_is_an_error() {
    for queries in [
        &["unclosed\""][..],
        &["a", "b[", "c"],
        &["a", "b", "(c"],
        &["/re/", "a"],
    ] {
        assert!(
            QueryDFA::builder().build_many(queries).is_err(),
            "{queries:?}"
        );
    }
}

#[test]
fn build_many_from_queries_matches_build_many() {
    let json = doc(USERS);
    let strs = ["users[*].name", "users[0].*"];
    let parsed: Vec<Query> =
        strs.iter().map(|q| q.parse().expect("parse")).collect();
    let from_queries =
        QueryDFA::builder().build_many_from_queries(&parsed).expect("compile");
    assert_eq!(
        summary(&from_queries.find_with_queries(&json)),
        summary(&many(&strs).find_with_queries(&json))
    );
}

#[test]
fn dfa_is_reusable_across_documents() {
    let dfa = many(&["name", "*.name", "[*].name"]);
    let first = doc(r#"{"name":"a","inner":{"name":"b"}}"#);
    let second = doc(r#"[{"name":"c"},{"other":1}]"#);
    assert_eq!(
        summary(&dfa.find_with_queries(&first)),
        pairs(&[("name", &[0]), ("inner.name", &[1])])
    );
    assert_eq!(
        summary(&dfa.find_with_queries(&second)),
        pairs(&[("[0].name", &[2])])
    );
}

/*!
# DFA-based Query Engine

This module implements an automaton-based query engine for JSON queries.

An input query is converted first to an epsilon-free NFA, which is then
determinized via the [subset construction](https://en.wikipedia.org/wiki/Powerset_construction)
to yield a deterministic finite automaton that can be simulated directly against
an input JSON document AST.

Several queries can also be determinized together into a [`QueryDFASet`],
whose accepting states record which of the queries accept, so that one walk
of a document answers all of them at once.

## Related Work

For an example of production-ready implementation, the
[regex_automata](https://docs.rs/regex-automata/latest/regex_automata/)
crate provides NFA and DFA implementations for regular expressions using
Thompson's construction and other techniques such as a Pike VM.
*/
use core::cmp::Ordering;
use serde_json_borrow::Value;
use std::{
    collections::{HashMap, VecDeque},
    fmt::Display,
    ops::ControlFlow,
    rc::Rc,
};

use crate::query::{
    QueryParseError,
    ast::Query,
    common::{JSONPointer, PathType, TransitionLabel},
    nfa::QueryNFASet,
};

/// Error returned when DFA determinization exceeds a configured state
/// budget.
///
/// Subset construction is worst-case exponential in the query size (e.g.
/// `(a|b)*.a.(a|b).(a|b)...` doubles the state count with every trailing
/// step), so a short adversarial query string can otherwise consume
/// unbounded time and memory. Services compiling untrusted queries should
/// use [`QueryDFA::from_query_bounded`] and treat this error as "query too
/// complex".
///
/// # Examples
///
/// ```
/// use jsongrep::query::{Query, QueryDFA};
/// use jsongrep::query::dfa::StateLimitExceeded;
///
/// // (a|b)*.a.(a|b)^8 determinizes to 513 states — a budget of 100
/// // catches it long before completion.
/// let query: Query = "(a|b)*.a.(a|b).(a|b).(a|b).(a|b).(a|b).(a|b).(a|b).(a|b)"
///     .parse()
///     .unwrap();
/// let err = QueryDFA::from_query_bounded(&query, 100).unwrap_err();
/// assert_eq!(err.limit, 100);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StateLimitExceeded {
    /// The state budget that would have been exceeded.
    pub limit: usize,
}

impl std::error::Error for StateLimitExceeded {}

impl Display for StateLimitExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "query is too complex: DFA construction would exceed {} states; \
             simplify repetitions/alternations in the query",
            self.limit
        )
    }
}

/// Error returned by the bounded string-to-DFA constructors: either the
/// query string failed to parse, or determinization hit the state budget.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum QueryCompileError {
    /// The query string failed to parse.
    Parse(QueryParseError),
    /// Determinization would exceed the configured state budget.
    StateLimit(StateLimitExceeded),
}

impl std::error::Error for QueryCompileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Parse(e) => Some(e),
            Self::StateLimit(e) => Some(e),
        }
    }
}

impl Display for QueryCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(e) => e.fmt(f),
            Self::StateLimit(e) => e.fmt(f),
        }
    }
}

impl From<QueryParseError> for QueryCompileError {
    fn from(e: QueryParseError) -> Self {
        Self::Parse(e)
    }
}

impl From<StateLimitExceeded> for QueryCompileError {
    fn from(e: StateLimitExceeded) -> Self {
        Self::StateLimit(e)
    }
}

/// Represents a Deterministic Finite Automaton (DFA) for JSON queries. An
/// important thing to note is that the alphabet depends on the query.
#[non_exhaustive]
#[derive(Debug)]
pub struct QueryDFA {
    /// The number of states in the DFA.
    pub num_states: usize,

    /// The starting state of the DFA.
    pub start_state: usize,

    /// Bitmap of accepting states.
    pub is_accepting: Vec<bool>,

    /// Transition table: transitions\[state\]\[`symbol_index`\] -> Option<`next_state`>.
    pub transitions: Vec<Vec<Option<usize>>>,

    /// The finite alphabet gathered from the input query.
    pub alphabet: Vec<TransitionLabel>,

    /// Mapping of field names to symbol indices in alphabet. Keyed by
    /// `String` so that lookups can be performed directly with a `&str`
    /// (via `Borrow<str>`) without allocating. Any encountered key while
    /// traversing that was not found from symbol extraction phase of the
    /// query AST is lumped together with all "other" keys, which
    /// corresponds to key ID `0`.
    pub key_to_key_id: HashMap<String, usize>,

    /// Maps non-overlapping ranges of array indices to their corresponding
    /// symbol IDs in the DFA's alphabet.
    ///
    /// Each tuple `(range, id)` represents a range `[range.start, range.end)`
    /// associated with a symbol ID, where the symbol is either a
    /// `TransitionLabel::Range` or `TransitionLabel::RangeFrom`. Ranges are
    /// constructed in `DFABuilder::finalize_ranges` to be disjoint and cover
    /// the domain `[0, usize::MAX]`.
    ///
    /// Individual index accesses (e.g., `Query::Index`) are represented as
    /// single-element ranges `[i, i+1)`. Used by `get_index_symbol_id` to
    /// resolve array indices to symbol IDs during DFA traversal.
    pub range_to_range_id: Vec<(std::ops::Range<usize>, usize)>,

    /// Whether fields are case-sensitive.
    pub case_insensitive: bool,
}

impl Display for QueryDFA {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "DFA States: {}", self.num_states)?;
        writeln!(f, "Start State: {}", self.start_state)?;
        writeln!(f, "Accepting States: {:?}", {
            self.is_accepting
                .iter()
                .enumerate()
                .filter_map(|(i, &b)| if b { Some(i) } else { None })
                .collect::<Vec<_>>()
        })?;
        self.fmt_alphabet_and_transitions(f)
    }
}

impl QueryDFA {
    /// Write the alphabet and transition table, shared by the [`Display`]
    /// impls of [`QueryDFA`] and [`QueryDFASet`].
    fn fmt_alphabet_and_transitions(
        &self,
        f: &mut std::fmt::Formatter<'_>,
    ) -> std::fmt::Result {
        writeln!(f, "Alphabet ({} symbols):", self.alphabet.len())?;
        for (i, sym) in self.alphabet.iter().enumerate() {
            writeln!(f, "\t{i}: {sym:?}")?;
        }
        writeln!(f, "Transitions:")?;
        for (st, row) in self.transitions.iter().enumerate() {
            writeln!(f, "\tstate {st}:")?;
            for (col, entry) in row.iter().enumerate() {
                match entry {
                    Some(dest) => writeln!(
                        f,
                        "\t\ton [{:?}] -> {}",
                        self.alphabet[col], dest
                    )?,
                    // No transition
                    None => writeln!(
                        f,
                        "\t\ton [{:?}] -> (dead)",
                        self.alphabet[col]
                    )?,
                }
            }
        }
        Ok(())
    }
}

impl QueryDFA {
    /// Constructs a new [`QueryDFA`] from a constructed [`Query`].
    ///
    /// # Panics
    ///
    /// Panics if the query contains [`Query::Regex`], which the engine does
    /// not implement yet. Queries obtained from the string parser can never
    /// contain it (the parser rejects `/regex/` syntax with
    /// [`QueryParseError::UnsupportedFeature`]); only hand-constructed ASTs
    /// can reach this panic.
    ///
    /// Construction is unbounded: an adversarial query can require an
    /// exponential number of DFA states. Use
    /// [`QueryDFA::from_query_bounded`] when compiling untrusted input.
    #[must_use]
    pub fn from_query(query: &Query) -> Self {
        // A usize::MAX budget cannot be exceeded.
        Self::build_from_query(query, false, usize::MAX)
            .unwrap_or_else(|_| unreachable!("unbounded DFA build"))
    }

    /// Constructs a new case-insensitive [`QueryDFA`] from a constructed
    /// [`Query`]. Field names in the query and in JSON keys are compared
    /// after lowercasing.
    ///
    /// # Panics
    ///
    /// Panics if the query contains [`Query::Regex`]; see
    /// [`QueryDFA::from_query`].
    ///
    /// Construction is unbounded; see [`QueryDFA::from_query`] and
    /// [`QueryDFA::from_query_bounded_ignore_case`].
    #[must_use]
    pub fn from_query_ignore_case(query: &Query) -> Self {
        // A usize::MAX budget cannot be exceeded.
        Self::build_from_query(query, true, usize::MAX)
            .unwrap_or_else(|_| unreachable!("unbounded DFA build"))
    }

    /// Attempt to construct a new [`QueryDFA`] from the query string.
    ///
    /// # Errors
    ///
    /// Returns an error in the case of an invalid query string.
    pub fn from_query_str(query: &str) -> Result<Self, QueryParseError> {
        let query: Query = query.parse()?;
        Ok(Self::from_query(&query))
    }

    /// Attempt to construct a new case-insensitive [`QueryDFA`] from the
    /// query string.
    ///
    /// # Errors
    ///
    /// Returns an error in the case of an invalid query string.
    pub fn from_query_str_ignore_case(
        query: &str,
    ) -> Result<Self, QueryParseError> {
        let query: Query = query.parse()?;
        Ok(Self::from_query_ignore_case(&query))
    }

    /// Constructs a new [`QueryDFA`] from a [`Query`], failing if
    /// determinization would exceed `max_states` DFA states.
    ///
    /// This is the constructor to use when queries come from untrusted
    /// input (network services, playgrounds): subset construction is
    /// worst-case exponential, and the budget turns a potential
    /// memory/CPU blowup into a clean error.
    ///
    /// The budget bounds the number of DFA states; per-state cost (and the
    /// NFA construction that precedes determinization) remains polynomial
    /// in the query length, so callers accepting untrusted queries should
    /// bound the query string length as well.
    ///
    /// # Errors
    ///
    /// Returns [`StateLimitExceeded`] when the budget is exhausted (a
    /// budget of `n` permits at most `n` states; a budget of `0` always
    /// fails).
    ///
    /// # Examples
    ///
    /// ```
    /// use jsongrep::query::{Query, QueryDFA};
    ///
    /// let query: Query = "users[*].name".parse().unwrap();
    /// let dfa = QueryDFA::from_query_bounded(&query, 10_000).unwrap();
    /// assert!(dfa.num_states <= 10_000);
    /// ```
    pub fn from_query_bounded(
        query: &Query,
        max_states: usize,
    ) -> Result<Self, StateLimitExceeded> {
        Self::build_from_query(query, false, max_states)
    }

    /// Case-insensitive variant of [`QueryDFA::from_query_bounded`].
    ///
    /// # Errors
    ///
    /// Returns [`StateLimitExceeded`] when the budget is exhausted.
    pub fn from_query_bounded_ignore_case(
        query: &Query,
        max_states: usize,
    ) -> Result<Self, StateLimitExceeded> {
        Self::build_from_query(query, true, max_states)
    }

    /// Parse a query string and compile it with a state budget in one step:
    /// the safe entry point for untrusted query strings.
    ///
    /// # Errors
    ///
    /// Returns [`QueryCompileError::Parse`] for invalid query strings and
    /// [`QueryCompileError::StateLimit`] when determinization would exceed
    /// `max_states`.
    ///
    /// # Examples
    ///
    /// ```
    /// use jsongrep::query::QueryDFA;
    ///
    /// let dfa =
    ///     QueryDFA::from_query_str_bounded("users[*].name", 10_000).unwrap();
    /// assert!(dfa.num_states <= 10_000);
    /// ```
    pub fn from_query_str_bounded(
        query: &str,
        max_states: usize,
    ) -> Result<Self, QueryCompileError> {
        let query: Query = query.parse()?;
        Ok(Self::from_query_bounded(&query, max_states)?)
    }

    /// Case-insensitive variant of [`QueryDFA::from_query_str_bounded`].
    ///
    /// # Errors
    ///
    /// Returns [`QueryCompileError`]; see
    /// [`QueryDFA::from_query_str_bounded`].
    pub fn from_query_str_bounded_ignore_case(
        query: &str,
        max_states: usize,
    ) -> Result<Self, QueryCompileError> {
        let query: Query = query.parse()?;
        Ok(Self::from_query_bounded_ignore_case(&query, max_states)?)
    }

    /// Shared constructor that threads `case_insensitive` into the builder.
    fn build_from_query(
        query: &Query,
        case_insensitive: bool,
        max_states: usize,
    ) -> Result<Self, StateLimitExceeded> {
        let mut builder = DFABuilder::new();
        builder.case_insensitive = case_insensitive;
        builder.max_states = max_states;
        builder.build_dfa(query)
    }

    /// Execute this compiled query against a JSON document, returning all
    /// matches.
    ///
    /// This is the preferred way to run queries. If you need to apply the same
    /// query to multiple documents, construct the [`QueryDFA`] once and call
    /// this method repeatedly.
    ///
    /// # Examples
    ///
    /// ```
    /// use jsongrep::{Value, query::QueryDFA};
    ///
    /// let json: Value = serde_json::from_str(r#"{"a": 1, "b": 2}"#).unwrap();
    /// let query = QueryDFA::from_query_str("a").unwrap();
    /// let results = query.find(&json);
    /// assert_eq!(results.len(), 1);
    /// ```
    #[must_use]
    pub fn find<'a>(&self, json: &'a Value<'a>) -> Vec<JSONPointer<'a>> {
        DFAQueryEngine::find_with_dfa(json, self)
    }

    /// Execute this compiled query, returning at most `limit` matches in
    /// document order.
    ///
    /// The traversal stops as soon as the limit is reached, so
    /// `find_limited(json, 1)` costs O(work until the first match) rather
    /// than a full document walk.
    ///
    /// # Examples
    ///
    /// ```
    /// use jsongrep::{Value, query::QueryDFA};
    ///
    /// let json: Value =
    ///     serde_json::from_str(r#"{"a": 1, "b": 2, "c": 3}"#).unwrap();
    /// let query = QueryDFA::from_query_str("*").unwrap();
    /// assert_eq!(query.find_limited(&json, 2).len(), 2);
    /// ```
    #[must_use]
    pub fn find_limited<'a>(
        &self,
        json: &'a Value<'a>,
        limit: usize,
    ) -> Vec<JSONPointer<'a>> {
        if limit == 0 {
            return Vec::new();
        }
        let mut results = Vec::new();
        let _: ControlFlow<()> =
            DFAQueryEngine::visit_with_dfa(json, self, |ptr| {
                results.push(ptr);
                if results.len() >= limit {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            });
        results
    }

    /// Execute this compiled query, invoking `visit` for each match in
    /// document order. Return [`ControlFlow::Break`] from the visitor to
    /// stop the search early; the break value is returned to the caller
    /// (`ControlFlow::Continue(())` means the whole document was searched).
    ///
    /// This is the zero-materialization primitive: existence checks and
    /// streaming consumers avoid collecting matches into a `Vec` entirely.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::ops::ControlFlow;
    /// use jsongrep::{Value, query::QueryDFA};
    ///
    /// let json: Value =
    ///     serde_json::from_str(r#"{"a": 1, "b": 2}"#).unwrap();
    /// let query = QueryDFA::from_query_str("*").unwrap();
    ///
    /// // Existence check: stop at the first match.
    /// let found = query
    ///     .for_each_match(&json, |_| ControlFlow::Break(()))
    ///     .is_break();
    /// assert!(found);
    /// ```
    pub fn for_each_match<'a, B, F>(
        &self,
        json: &'a Value<'a>,
        visit: F,
    ) -> ControlFlow<B>
    where
        F: FnMut(JSONPointer<'a>) -> ControlFlow<B>,
    {
        DFAQueryEngine::visit_with_dfa(json, self, visit)
    }

    /// Like [`QueryDFA::for_each_match`], but starts the walk of `json` in
    /// `state` with `path` as the path already taken. Used to search one
    /// JSONL record as if it were an element of the whole input array.
    pub(crate) fn for_each_match_from<'a, B, F>(
        &self,
        state: usize,
        path: &mut Vec<PathType>,
        json: &'a Value<'a>,
        mut visit: F,
    ) -> ControlFlow<B>
    where
        F: FnMut(JSONPointer<'a>) -> ControlFlow<B>,
    {
        DFAQueryEngine::traverse_json(self, state, path, json, &mut |_, ptr| {
            visit(ptr)
        })
    }

    /// Check if a given state is accepting/final.
    #[must_use]
    pub fn is_accepting_state(&self, state: usize) -> bool {
        state < self.num_states && self.is_accepting[state]
    }

    /// Get the symbol index for a field name. When the DFA was built with
    /// case-insensitive matching, the key is lowercased before lookup.
    ///
    /// This is called for every key of every object visited during a
    /// document walk, so the common paths must not allocate: case-sensitive
    /// lookups probe the map directly with the borrowed key, and
    /// case-insensitive lookups only allocate a lowercased copy when the key
    /// contains ASCII uppercase or any non-ASCII character (for pure
    /// lowercase-ASCII keys, lowercasing is a guaranteed no-op).
    #[must_use]
    pub fn get_field_symbol_id(&self, field: &str) -> usize {
        let id = if self.case_insensitive
            && !field.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase())
        {
            self.key_to_key_id.get(field.to_lowercase().as_str())
        } else {
            // Case-sensitive, or already ASCII-lowercase so lowercasing
            // would be a no-op.
            self.key_to_key_id.get(field)
        };
        id.copied().unwrap_or(TransitionLabel::other_idx())
    }

    /// Get the symbol index for an array index by performing a binary search
    /// over the sorted vector of all range entries.
    #[must_use]
    pub fn get_index_symbol_id(&self, index: usize) -> Option<usize> {
        // Perform a binary search to find the range that contains the index,
        // if any. If the index is not found, return the "other" symbol.
        self.range_to_range_id
            .binary_search_by(|(range, _)| {
                if index < range.start {
                    Ordering::Greater
                } else if index >= range.end {
                    Ordering::Less
                } else {
                    Ordering::Equal
                }
            })
            .map_or(None, |i| Some(self.range_to_range_id[i].1))
    }

    /// Get the next state given current state and symbol.
    #[must_use]
    pub fn transition(&self, state: usize, symbol_id: usize) -> Option<usize> {
        if state < self.num_states && symbol_id < self.alphabet.len() {
            self.transitions[state][symbol_id]
        } else {
            None
        }
    }
}

/// A value matched by at least one query of a [`QueryDFASet`], together with
/// the queries that matched it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetMatch<'a> {
    /// Path to, and reference of, the matched value.
    pub pointer: JSONPointer<'a>,
    /// Ascending indices (into the set's query list) of every query whose
    /// path language contains this value's path. Never empty.
    pub queries: Vec<usize>,
}

/// Several queries compiled into a single [`QueryDFA`], whose accepting
/// states remember *which* queries accept there.
///
/// This is the many-query analogue of [`QueryDFA`], in the spirit of
/// `RegexSet` or `grep -e q1 -e q2`: the document is walked once, every
/// matched value is reported once, and each match carries the indices of the
/// queries that matched it. The alphabet (field symbols and the disjoint
/// index-range partition) is shared across all queries, so compiling a set is
/// no more expensive than compiling the disjunction of its members.
///
/// # Examples
///
/// ```text
/// use jsongrep::{Value, query::QueryDFASet};
///
/// let json: Value = serde_json::from_str(
///     r#"{"users": [{"name": "Ada", "age": 36}, {"name": "Bob"}]}"#,
/// ).unwrap();
/// let set = QueryDFASet::from_query_strs(&[
///     "users[*].name",
///     "users[*].*",
///     "nowhere",
/// ]).unwrap();
///
/// let matches = set.find(&json);
/// assert_eq!(matches.len(), 3);
/// // "name" values are matched by both the first and the second query.
/// assert_eq!(matches[0].queries, vec![0, 1]);
/// // "age" only by the second one.
/// assert_eq!(matches[1].queries, vec![1]);
/// ```
#[non_exhaustive]
#[derive(Debug)]
pub struct QueryDFASet {
    /// The union automaton: it accepts exactly the paths accepted by at
    /// least one query in the set and can be run on its own (e.g. via
    /// [`QueryDFA::find`]) when the matching queries are not needed.
    pub dfa: QueryDFA,

    /// `accepting_queries`\[state\] = ascending indices of the queries that
    /// accept in `state`; empty for non-accepting states.
    pub accepting_queries: Vec<Vec<usize>>,

    /// The number of queries in the set.
    pub num_queries: usize,
}

impl Display for QueryDFASet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "DFA States: {}", self.dfa.num_states)?;
        writeln!(f, "Start State: {}", self.dfa.start_state)?;
        writeln!(f, "Queries: {}", self.num_queries)?;
        writeln!(f, "Accepting States: {:?}", {
            self.accepting_queries
                .iter()
                .enumerate()
                .filter(|(_, queries)| !queries.is_empty())
                .collect::<Vec<_>>()
        })?;
        self.dfa.fmt_alphabet_and_transitions(f)
    }
}

impl QueryDFASet {
    /// Compiles `queries` into one [`QueryDFASet`]. The index of a query in
    /// this slice is the index reported in [`SetMatch::queries`]. An empty
    /// slice yields a set that matches nothing.
    ///
    /// # Panics
    ///
    /// Panics if a query contains [`Query::Regex`]; see
    /// [`QueryDFA::from_query`].
    ///
    /// Construction is unbounded; use [`QueryDFASet::from_queries_bounded`]
    /// when compiling untrusted input.
    #[must_use]
    pub fn from_queries(queries: &[Query]) -> Self {
        // A usize::MAX budget cannot be exceeded.
        Self::build(queries, false, usize::MAX)
            .unwrap_or_else(|_| unreachable!("unbounded DFA set build"))
    }

    /// Case-insensitive variant of [`QueryDFASet::from_queries`]: field
    /// names of every query and JSON keys are compared after lowercasing.
    ///
    /// # Panics
    ///
    /// Panics if a query contains [`Query::Regex`]; see
    /// [`QueryDFA::from_query`].
    #[must_use]
    pub fn from_queries_ignore_case(queries: &[Query]) -> Self {
        // A usize::MAX budget cannot be exceeded.
        Self::build(queries, true, usize::MAX)
            .unwrap_or_else(|_| unreachable!("unbounded DFA set build"))
    }

    /// Parses every query string and compiles them into one
    /// [`QueryDFASet`].
    ///
    /// # Errors
    ///
    /// Returns the first query string's parse error.
    pub fn from_query_strs<S: AsRef<str>>(
        queries: &[S],
    ) -> Result<Self, QueryParseError> {
        let queries = parse_all(queries)?;
        Ok(Self::from_queries(&queries))
    }

    /// Case-insensitive variant of [`QueryDFASet::from_query_strs`].
    ///
    /// # Errors
    ///
    /// Returns the first query string's parse error.
    pub fn from_query_strs_ignore_case<S: AsRef<str>>(
        queries: &[S],
    ) -> Result<Self, QueryParseError> {
        let queries = parse_all(queries)?;
        Ok(Self::from_queries_ignore_case(&queries))
    }

    /// Compiles `queries` into one [`QueryDFASet`], failing if
    /// determinization would exceed `max_states` DFA states. The budget
    /// applies to the combined automaton, not to each query separately.
    ///
    /// # Errors
    ///
    /// Returns [`StateLimitExceeded`] when the budget is exhausted; see
    /// [`QueryDFA::from_query_bounded`].
    pub fn from_queries_bounded(
        queries: &[Query],
        max_states: usize,
    ) -> Result<Self, StateLimitExceeded> {
        Self::build(queries, false, max_states)
    }

    /// Case-insensitive variant of [`QueryDFASet::from_queries_bounded`].
    ///
    /// # Errors
    ///
    /// Returns [`StateLimitExceeded`] when the budget is exhausted.
    pub fn from_queries_bounded_ignore_case(
        queries: &[Query],
        max_states: usize,
    ) -> Result<Self, StateLimitExceeded> {
        Self::build(queries, true, max_states)
    }

    /// Parses every query string and compiles them with a state budget in
    /// one step: the safe entry point for untrusted query strings.
    ///
    /// # Errors
    ///
    /// Returns [`QueryCompileError::Parse`] for the first invalid query
    /// string and [`QueryCompileError::StateLimit`] when determinization
    /// would exceed `max_states`.
    pub fn from_query_strs_bounded<S: AsRef<str>>(
        queries: &[S],
        max_states: usize,
    ) -> Result<Self, QueryCompileError> {
        let queries = parse_all(queries)?;
        Ok(Self::from_queries_bounded(&queries, max_states)?)
    }

    /// Case-insensitive variant of [`QueryDFASet::from_query_strs_bounded`].
    ///
    /// # Errors
    ///
    /// Returns [`QueryCompileError`]; see
    /// [`QueryDFASet::from_query_strs_bounded`].
    pub fn from_query_strs_bounded_ignore_case<S: AsRef<str>>(
        queries: &[S],
        max_states: usize,
    ) -> Result<Self, QueryCompileError> {
        let queries = parse_all(queries)?;
        Ok(Self::from_queries_bounded_ignore_case(&queries, max_states)?)
    }

    /// Shared constructor that threads `case_insensitive` into the builder.
    fn build(
        queries: &[Query],
        case_insensitive: bool,
        max_states: usize,
    ) -> Result<Self, StateLimitExceeded> {
        let mut builder = DFABuilder::new();
        builder.case_insensitive = case_insensitive;
        builder.max_states = max_states;
        builder.build_set(queries)
    }

    /// The queries (ascending) that accept in `state`; empty if `state` is
    /// not an accepting state.
    #[must_use]
    pub fn accepting_queries_of(&self, state: usize) -> &[usize] {
        self.accepting_queries.get(state).map_or(&[], Vec::as_slice)
    }

    /// Executes every query of the set in one document walk, returning each
    /// matched value once in document order along with the queries that
    /// matched it.
    #[must_use]
    pub fn find<'a>(&self, json: &'a Value<'a>) -> Vec<SetMatch<'a>> {
        let mut results = Vec::new();
        let _: ControlFlow<()> = self.for_each_match(json, |m| {
            results.push(m);
            ControlFlow::Continue(())
        });
        results
    }

    /// Like [`QueryDFASet::find`], but returns at most `limit` matches and
    /// stops walking the document as soon as the limit is reached.
    #[must_use]
    pub fn find_limited<'a>(
        &self,
        json: &'a Value<'a>,
        limit: usize,
    ) -> Vec<SetMatch<'a>> {
        if limit == 0 {
            return Vec::new();
        }
        let mut results = Vec::new();
        let _: ControlFlow<()> = self.for_each_match(json, |m| {
            results.push(m);
            if results.len() >= limit {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        results
    }

    /// Executes every query of the set in one document walk, invoking
    /// `visit` for each matched value in document order; see
    /// [`QueryDFA::for_each_match`] for the early-exit protocol.
    ///
    /// # Examples
    ///
    /// ```text
    /// use std::ops::ControlFlow;
    /// use jsongrep::{Value, query::QueryDFASet};
    ///
    /// let json: Value = serde_json::from_str(r#"{"a": 1, "b": 2}"#).unwrap();
    /// let set = QueryDFASet::from_query_strs(&["a", "b", "c"]).unwrap();
    ///
    /// // Which queries match anywhere in the document?
    /// let mut hit = vec![false; set.num_queries];
    /// let _: ControlFlow<()> = set.for_each_match(&json, |m| {
    ///     m.queries.iter().for_each(|&q| hit[q] = true);
    ///     ControlFlow::Continue(())
    /// });
    /// assert_eq!(hit, vec![true, true, false]);
    /// ```
    pub fn for_each_match<'a, B, F>(
        &self,
        json: &'a Value<'a>,
        mut visit: F,
    ) -> ControlFlow<B>
    where
        F: FnMut(SetMatch<'a>) -> ControlFlow<B>,
    {
        DFAQueryEngine::visit_states_with_dfa(json, &self.dfa, |state, ptr| {
            visit(SetMatch {
                pointer: ptr,
                queries: self.accepting_queries[state].clone(),
            })
        })
    }

    /// Counts, in one document walk, how many values each query of the set
    /// matches. Entry `i` is the number of values query `i` matches on its
    /// own, i.e. the length of [`QueryDFA::find`] for that query alone.
    ///
    /// # Examples
    ///
    /// ```text
    /// use jsongrep::{Value, query::QueryDFASet};
    ///
    /// let json: Value = serde_json::from_str(
    ///     r#"{"users": [{"name": "Ada", "age": 36}, {"name": "Bob"}]}"#,
    /// ).unwrap();
    /// let set = QueryDFASet::from_query_strs(&[
    ///     "users[*].name",
    ///     "users[*].*",
    ///     "nowhere",
    /// ]).unwrap();
    ///
    /// assert_eq!(set.count_per_query(&json), vec![2, 3, 0]);
    /// ```
    #[must_use]
    pub fn count_per_query<'a>(&self, json: &'a Value<'a>) -> Vec<usize> {
        self.count_per_query_limited(json, usize::MAX)
    }

    /// Like [`QueryDFASet::count_per_query`], but only the first `limit`
    /// matched values (the ones [`QueryDFASet::find_limited`] would return)
    /// are tallied, and the walk stops as soon as they have been seen. A
    /// value matched by several queries counts once towards `limit` and once
    /// for each of its queries.
    #[must_use]
    pub fn count_per_query_limited<'a>(
        &self,
        json: &'a Value<'a>,
        limit: usize,
    ) -> Vec<usize> {
        let mut counts = vec![0; self.num_queries];
        if limit == 0 {
            return counts;
        }
        let mut seen = 0usize;
        let _: ControlFlow<()> = DFAQueryEngine::visit_states_with_dfa(
            json,
            &self.dfa,
            |state, _| {
                for &query in &self.accepting_queries[state] {
                    counts[query] += 1;
                }
                seen += 1;
                if seen >= limit {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        counts
    }

    /// The queries (ascending) that match at least one value of `json`,
    /// like `RegexSet::matches`. The walk stops as soon as every query of
    /// the set has matched.
    ///
    /// # Examples
    ///
    /// ```text
    /// use jsongrep::{Value, query::QueryDFASet};
    ///
    /// let json: Value = serde_json::from_str(r#"{"a": 1, "b": 2}"#).unwrap();
    /// let set = QueryDFASet::from_query_strs(&["c", "b", "a"]).unwrap();
    ///
    /// assert_eq!(set.matching_queries(&json), vec![1, 2]);
    /// ```
    #[must_use]
    pub fn matching_queries<'a>(&self, json: &'a Value<'a>) -> Vec<usize> {
        let mut hit = vec![false; self.num_queries];
        let mut remaining = self.num_queries;
        let _: ControlFlow<()> = DFAQueryEngine::visit_states_with_dfa(
            json,
            &self.dfa,
            |state, _| {
                for &query in &self.accepting_queries[state] {
                    if !hit[query] {
                        hit[query] = true;
                        remaining -= 1;
                    }
                }
                if remaining == 0 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        hit.iter()
            .enumerate()
            .filter_map(|(query, &hit)| hit.then_some(query))
            .collect()
    }
}

/// Parses every query string, stopping at the first failure.
fn parse_all<S: AsRef<str>>(
    queries: &[S],
) -> Result<Vec<Query>, QueryParseError> {
    queries.iter().map(|q| q.as_ref().parse()).collect()
}

/// Builder for constructing a DFA from a given `Query` instance.
struct DFABuilder {
    /// The constructed finite alphabet of extracted DFA symbols from the query.
    alphabet: Vec<TransitionLabel>,

    /// Mapping of keys/fields to their index in the alphabet.
    key_to_key_id: HashMap<String, usize>,

    /// Store the original ranges from the raw queries so that they can be
    /// deduplicated and made disjoint for deterministic transition edges in
    /// the constructed DFA. This includes direct indexing and range queries.
    collected_ranges: Vec<(usize, usize)>,

    /// Sorted array of tuples containing the disjoint ranges by start index and
    /// their respective index in the alphabet.
    range_to_range_id: Vec<(std::ops::Range<usize>, usize)>,

    /// Whether fields are case-sensitive.
    pub case_insensitive: bool,

    /// Maximum number of DFA states determinization may create before
    /// aborting with [`StateLimitExceeded`].
    max_states: usize,
}

impl DFABuilder {
    fn new() -> Self {
        Self {
            // start with only the "other" symbol
            alphabet: vec![TransitionLabel::Other],
            key_to_key_id: HashMap::new(),
            collected_ranges: Vec::new(),
            range_to_range_id: Vec::new(),
            case_insensitive: false,
            max_states: usize::MAX,
        }
    }

    /// Recursively extract all symbols from a query to build the alphabet.
    fn extract_symbols(&mut self, query: &Query) {
        match query {
            Query::Field(name) => {
                // When case-insensitive, store the lowercased form so that
                // JSON keys are matched after normalization.
                let normalized = if self.case_insensitive {
                    name.to_lowercase()
                } else {
                    name.clone()
                };
                if !self.key_to_key_id.contains_key(&normalized) {
                    let symbol_id = self.alphabet.len();
                    self.alphabet.push(TransitionLabel::Field(Rc::new(
                        normalized.clone(),
                    )));
                    self.key_to_key_id.insert(normalized, symbol_id);
                }
            }
            Query::FieldWildcard => {
                // NOTE: Continue; don't record a symbol as a field wildcard
                // can match on either our collected named fields or the "Other"
                // symbol; only use `TransitionLabel::FieldWildcard` in the NFA
                // representation
            }
            Query::Index(idx) => {
                // Represent individual index as a single-element range
                // [idx: idx + 1). Saturate on usize::MAX: the resulting
                // empty range matches nothing, which is correct because an
                // element at that index cannot exist (and it must not wrap
                // to an inverted range or panic in debug builds).
                self.collected_ranges.push((*idx, idx.saturating_add(1)));
            }
            Query::Range(s, e) => {
                self.collected_ranges.push((
                    (*s).unwrap_or(usize::MIN),
                    (*e).unwrap_or(usize::MAX),
                ));
            }
            Query::RangeFrom(s) => self.collected_ranges.push((*s, usize::MAX)),
            Query::ArrayWildcard => {
                // Treat array wildcard as unbounded range query, as they are
                // equivalent
                self.collected_ranges.push((usize::MIN, usize::MAX));
            }
            Query::Disjunction(queries) | Query::Sequence(queries) => {
                for q in queries {
                    self.extract_symbols(q);
                }
            }
            Query::KleeneStar(q) | Query::Optional(q) => {
                self.extract_symbols(q);
            }
            // Any unsupported operators
            Query::Regex(_) => unimplemented!(),
        }
    }

    /// Sorts and builds disjoint ranges from the collected ranges, updating the
    /// `alphabet` and `range_to_range_id` with the finalized ranges.
    fn finalize_ranges(&mut self) {
        // Collect all unique endpoints
        let mut points: Vec<usize> = Vec::new();
        for &(start, end) in &self.collected_ranges {
            if start < end {
                // Only consider valid ranges
                points.push(start);
                points.push(end);
            }
        }

        // Sort and de-duplicate endpoints
        points.sort_unstable();
        points.dedup();

        // Create disjoint ranges from consecutive endpoints
        let mut disjoint_ranges = Vec::new();

        // NOTE: use `saturating_sub` here to handle edge cases of empty or
        // single-value `points` array (only want to create ranges from each
        // pairwise consecutive elements)
        //
        // Here, if subtracting 1 produces a negative value, the value goes
        // to 0 (lower numeric bound) instead of overflowing.
        for i in 0..points.len().saturating_sub(1) {
            let start = points[i];
            let end = points[i + 1];
            // skip invalid ranges (end < start or empty case start == end)
            if start < end {
                disjoint_ranges.push(start..end);
            }
        }

        // Assign symbol IDs to the disjoint ranges
        for range in disjoint_ranges {
            let symbol_id = self.alphabet.len();
            self.alphabet.push(TransitionLabel::Range(range.start, range.end));
            self.range_to_range_id.push((range, symbol_id));
        }

        // Ensure that `range_to_range_id` is sorted for binary search on each
        // range's start value
        self.range_to_range_id.sort_by_key(|a| a.0.start);
    }

    /// Precompute, for each NFA transition label, the set of DFA alphabet
    /// symbols that the label can consume. This hoists all label/symbol
    /// compatibility logic (including case-insensitive lowercasing) out of
    /// the subset-construction inner loop: determinization then only walks
    /// the actual transitions of member NFA states instead of re-matching
    /// every label against every symbol for every DFA state.
    fn label_to_symbols(&self, labels: &[TransitionLabel]) -> Vec<Vec<usize>> {
        labels
            .iter()
            .map(|label| match label {
                // A named field consumes exactly its own alphabet symbol.
                // When case-insensitive, the alphabet and key map store
                // lowercased names (see `extract_symbols`), so normalize
                // once here.
                TransitionLabel::Field(name) => {
                    let id = if self.case_insensitive {
                        self.key_to_key_id
                            .get(name.to_lowercase().as_str())
                            .copied()
                    } else {
                        self.key_to_key_id.get(name.as_str()).copied()
                    };
                    // `extract_symbols` registers every field of the query
                    // before determinization, so a miss is unreachable via
                    // `build_dfa`.
                    debug_assert!(
                        id.is_some(),
                        "NFA field label {name:?} missing from key map"
                    );
                    id.map_or_else(Vec::new, |id| vec![id])
                }

                // A field wildcard consumes any field symbol as well as the
                // "other" symbol (keys not named in the query).
                TransitionLabel::FieldWildcard => {
                    let mut ids = vec![TransitionLabel::other_idx()];
                    ids.extend(self.alphabet.iter().enumerate().filter_map(
                        |(id, sym)| {
                            matches!(sym, TransitionLabel::Field(_))
                                .then_some(id)
                        },
                    ));
                    ids
                }

                // A range label consumes every disjoint alphabet range that
                // it fully includes.
                TransitionLabel::Range(start, end) => self
                    .range_to_range_id
                    .iter()
                    .filter(|(range, _)| {
                        start <= &range.start && &range.end <= end
                    })
                    .map(|&(_, id)| id)
                    .collect(),

                // An open-ended range consumes every disjoint alphabet range
                // that starts at or after it.
                TransitionLabel::RangeFrom(start) => self
                    .range_to_range_id
                    .iter()
                    .filter(|(range, _)| start <= &range.start)
                    .map(|&(_, id)| id)
                    .collect(),

                // `Other` never appears in `pos_to_label` (labels come from
                // query atoms), but map it to the "other" symbol for
                // completeness.
                TransitionLabel::Other => vec![TransitionLabel::other_idx()],
            })
            .collect()
    }

    /// Use subset construction to convert the constructed epsilon-free NFAs to
    /// a DFA, producing a `QueryDFA` together with, for every DFA state, the
    /// ascending indices of the queries accepting in it (the DFA state is
    /// accepting iff that list is non-empty). For each DFA state, we map it
    /// to a set of NFA states, represented as a fixed-width bitset
    /// (`Vec<u64>`) to keep hashing and set operations cheap.
    fn determinize(
        &mut self,
        nfa: &QueryNFASet,
    ) -> Result<(QueryDFA, Vec<Vec<usize>>), StateLimitExceeded> {
        let blocks = nfa.num_states.div_ceil(64);
        let alphabet_len = self.alphabet.len();

        // For each NFA label, which alphabet symbols it can consume.
        let label_to_symbols = self.label_to_symbols(&nfa.pos_to_label);

        // Map from a set of NFA states (bitset) to its DFA state index.
        let mut nfa_states_to_dfa_state: HashMap<Vec<u64>, usize> =
            HashMap::new();

        // Queue of DFA state indices to process.
        let mut work_queue: VecDeque<usize> = VecDeque::new();

        // dfa_states[DFA state] -> set of NFA states
        let mut dfa_states: Vec<Vec<u64>> = Vec::new();

        // Transition table for the DFA
        let mut transitions: Vec<Vec<Option<usize>>> = Vec::new();

        // Queries accepting in each DFA state
        let mut accepting_queries: Vec<Vec<usize>> = Vec::new();

        // Initialize with the start state (all NFA start states at once)
        let mut start_set = vec![0u64; blocks];
        for &start in &nfa.start_states {
            start_set[start / 64] |= 1 << (start % 64);
        }
        accepting_queries.push(nfa.accepting_queries(&start_set));
        nfa_states_to_dfa_state.insert(start_set.clone(), 0);
        dfa_states.push(start_set);
        work_queue.push_back(0);
        transitions.push(vec![None; alphabet_len]);

        // Process each DFA state
        while let Some(current_dfa_state) = work_queue.pop_front() {
            // Clone the (small) bitset so we can push new states below.
            let current_set = dfa_states[current_dfa_state].clone();

            // Reachable NFA states per alphabet symbol, built in a single
            // pass over the member states' transitions.
            let mut next_sets: Vec<Option<Vec<u64>>> = vec![None; alphabet_len];

            for (block_idx, &block) in current_set.iter().enumerate() {
                let mut bits = block;
                while bits != 0 {
                    let nfa_state =
                        block_idx * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1; // clear lowest set bit

                    for &(label_idx, dest_state) in &nfa.transitions[nfa_state]
                    {
                        for &symbol_id in &label_to_symbols[label_idx] {
                            let set = next_sets[symbol_id]
                                .get_or_insert_with(|| vec![0u64; blocks]);
                            set[dest_state / 64] |= 1 << (dest_state % 64);
                        }
                    }
                }
            }

            // Create or find the DFA state for each non-empty successor set.
            for (symbol_id, next_nfa_states) in
                next_sets.into_iter().enumerate()
            {
                let Some(next_nfa_states) = next_nfa_states else {
                    continue;
                };

                let next_dfa_state = if let Some(&dfa_state) =
                    nfa_states_to_dfa_state.get(&next_nfa_states)
                {
                    dfa_state
                } else {
                    // New DFA state: accepting for every query with an
                    // accepting member NFA state.
                    let new_dfa_state = dfa_states.len();
                    if new_dfa_state >= self.max_states {
                        return Err(StateLimitExceeded {
                            limit: self.max_states,
                        });
                    }
                    accepting_queries
                        .push(nfa.accepting_queries(&next_nfa_states));
                    dfa_states.push(next_nfa_states.clone());
                    nfa_states_to_dfa_state
                        .insert(next_nfa_states, new_dfa_state);
                    work_queue.push_back(new_dfa_state);
                    transitions.push(vec![None; alphabet_len]);
                    new_dfa_state
                };

                // Add transition
                transitions[current_dfa_state][symbol_id] =
                    Some(next_dfa_state);
            }
        }

        let dfa = QueryDFA {
            num_states: dfa_states.len(),
            start_state: 0,
            is_accepting: accepting_queries
                .iter()
                .map(|queries| !queries.is_empty())
                .collect(),
            transitions,
            // use the existing constructed finite alphabet from the DFABuilder
            alphabet: std::mem::take(&mut self.alphabet),
            key_to_key_id: std::mem::take(&mut self.key_to_key_id),
            range_to_range_id: std::mem::take(&mut self.range_to_range_id),
            case_insensitive: self.case_insensitive,
        };
        Ok((dfa, accepting_queries))
    }

    /// Builds a deterministic finite automaton from a query.
    ///
    /// First, all the symbols from the query are extracted to obtain a
    /// finite alphabet. Then, potentially overlapping symbols like ranges are
    /// made disjoint. After this, the DFA is constructed first by turning the
    /// query into an epsilon-free NFA via the Glushkov construction, and then
    /// determinized to obtain the final DFA.
    fn build_dfa(
        &mut self,
        query: &Query,
    ) -> Result<QueryDFA, StateLimitExceeded> {
        // Every DFA has at least the start state, so a zero budget can
        // never be honored (this also covers the empty-query fast path
        // below, which returns a one-state DFA).
        if self.max_states == 0 {
            return Err(StateLimitExceeded { limit: 0 });
        }

        // Handle empty query case: match root (identity)
        if let Query::Sequence(steps) = query
            && steps.is_empty()
        {
            return Ok(QueryDFA {
                num_states: 1,
                start_state: 0,
                is_accepting: vec![true],
                transitions: vec![],
                alphabet: vec![],
                key_to_key_id: HashMap::new(),
                range_to_range_id: vec![],
                case_insensitive: false,
            });
        }

        // Extract symbols to obtain finite alphabet
        self.extract_symbols(query);

        // Make overlapping ranges disjoint
        self.finalize_ranges();

        // Create epsilon-free NFA via Glushkov construction
        let nfa = QueryNFASet::from_queries(std::slice::from_ref(query));

        // Determinize the NFA to achieve the DFA
        self.determinize(&nfa).map(|(dfa, _)| dfa)
    }

    /// Builds one deterministic finite automaton recognizing the union of
    /// several queries, tagging each state with the queries accepting in it.
    ///
    /// The alphabet is extracted from *all* queries up front, so field names
    /// share symbols across queries and the disjoint index ranges partition
    /// the union of every query's ranges. The queries' Glushkov NFAs are then
    /// laid out in one state universe and determinized together.
    fn build_set(
        &mut self,
        queries: &[Query],
    ) -> Result<QueryDFASet, StateLimitExceeded> {
        if self.max_states == 0 {
            return Err(StateLimitExceeded { limit: 0 });
        }

        for query in queries {
            self.extract_symbols(query);
        }
        self.finalize_ranges();

        let nfa = QueryNFASet::from_queries(queries);
        let (dfa, accepting_queries) = self.determinize(&nfa)?;
        Ok(QueryDFASet { dfa, accepting_queries, num_queries: queries.len() })
    }
}

/// A query engine that uses a DFA to find matches in a JSON document based on
/// the provided query.
#[derive(Debug)]
pub struct DFAQueryEngine;

impl DFAQueryEngine {
    /// Performs a depth-first search over the JSON document AST, invoking the
    /// visitor with the accepting DFA state and the match. The visitor
    /// returns [`ControlFlow::Break`] to stop the traversal early (e.g. after
    /// enough matches have been seen); the break propagates straight up
    /// through the recursion, so an early stop costs no further document
    /// work.
    fn traverse_json<'a, B, F>(
        dfa: &QueryDFA,
        current_state: usize,
        path: &mut Vec<PathType>,
        value: &'a Value<'a>,
        visit: &mut F,
    ) -> ControlFlow<B>
    where
        F: FnMut(usize, JSONPointer<'a>) -> ControlFlow<B>,
    {
        // Check if current state is accepting
        if dfa.is_accepting_state(current_state) {
            visit(
                current_state,
                JSONPointer {
                    path: path.clone(), // clone path only for result
                    value,
                },
            )?;
        }

        match value {
            Value::Object(map) => {
                for (key, val) in map.as_vec() {
                    // Borrow the document key as a plain `&str` once, up
                    // front (CowStr derefs to str).
                    let key: &str = key;

                    // Get symbol ID for this field
                    let symbol_id = dfa.get_field_symbol_id(key);

                    // Try to transition on this symbol
                    if let Some(next_state) =
                        dfa.transition(current_state, symbol_id)
                    {
                        // Reuse the interned key from the query alphabet when
                        // it is the same string as the document key (true for
                        // a case-sensitive Field symbol; the equality check
                        // guards against externally mutated `key_to_key_id`);
                        // otherwise allocate.
                        let key_rc: Rc<String> =
                            match dfa.alphabet.get(symbol_id) {
                                Some(TransitionLabel::Field(interned))
                                    if !dfa.case_insensitive
                                        && interned.as_str() == key =>
                                {
                                    Rc::clone(interned)
                                }
                                _ => Rc::new(key.to_string()),
                            };
                        path.push(PathType::Field(key_rc));

                        // Recurse on the extended path
                        let flow = Self::traverse_json(
                            dfa, next_state, path, val, visit,
                        );

                        // Backtrack by removing what we just added
                        path.pop();
                        flow?;
                    }
                }
            }
            Value::Array(vals) => {
                for (idx, val) in vals.iter().enumerate() {
                    // Get symbol ID for this index
                    if let Some(symbol_id) = dfa.get_index_symbol_id(idx) {
                        // Try to transition on this symbol
                        if let Some(next_state) =
                            dfa.transition(current_state, symbol_id)
                        {
                            // Extend the current path
                            path.push(PathType::Index(idx));

                            // Recurse on the extended path
                            let flow = Self::traverse_json(
                                dfa, next_state, path, val, visit,
                            );

                            // Backtrack
                            path.pop();
                            flow?;
                        }
                    }
                    // If get_index_symbol_id returns None, skip this index (no valid transition)
                }
            }
            // Leaf JSON nodes - no further traversal needed
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::Str(_) => {
            }
        }

        ControlFlow::Continue(())
    }
}

impl DFAQueryEngine {
    /// Search a JSON document using a pre-compiled [`QueryDFA`].
    ///
    /// This is useful when the same query is applied to multiple documents,
    /// as it avoids re-compiling the DFA on each call.
    #[must_use]
    pub fn find_with_dfa<'a>(
        json: &'a Value<'a>,
        dfa: &QueryDFA,
    ) -> Vec<JSONPointer<'a>> {
        let mut results = Vec::new();
        let _: ControlFlow<()> = Self::visit_with_dfa(json, dfa, |ptr| {
            results.push(ptr);
            ControlFlow::Continue(())
        });
        results
    }

    /// Search a JSON document using a pre-compiled [`QueryDFA`], invoking
    /// `visit` for each match in document order.
    ///
    /// The visitor returns [`ControlFlow::Break`] to stop the search early;
    /// the remainder of the document is then not traversed and the break
    /// value is returned. This is the primitive behind [`QueryDFA::find`],
    /// [`QueryDFA::find_limited`], and [`QueryDFA::for_each_match`]; the
    /// latter is the public entry point for existence checks or streaming
    /// consumption where materializing every match up front is wasteful.
    fn visit_with_dfa<'a, B, F>(
        json: &'a Value<'a>,
        dfa: &QueryDFA,
        mut f: F,
    ) -> ControlFlow<B>
    where
        F: FnMut(JSONPointer<'a>) -> ControlFlow<B>,
    {
        Self::visit_states_with_dfa(json, dfa, |_, ptr| f(ptr))
    }

    /// Like [`DFAQueryEngine::visit_with_dfa`], but also hands the visitor
    /// the accepting DFA state of each match, which is what lets a
    /// [`QueryDFASet`] report the queries behind a match.
    fn visit_states_with_dfa<'a, B, F>(
        json: &'a Value<'a>,
        dfa: &QueryDFA,
        mut f: F,
    ) -> ControlFlow<B>
    where
        F: FnMut(usize, JSONPointer<'a>) -> ControlFlow<B>,
    {
        let mut path = Vec::new();
        Self::traverse_json(dfa, dfa.start_state, &mut path, json, &mut f)
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context;
    use std::borrow::Cow;

    use super::*;
    use crate::query::QueryBuilder;
    use crate::query::common::JSONPointer;

    /// Creates the following simple JSON object for testing:
    /// ````
    /// {
    ///   "foo": {
    ///     "bar": "val"
    ///   },
    ///   "baz": [1, 2, 3, 4, 5],
    ///   "other": 42
    /// }
    /// ```
    fn create_simple_test_json() -> Value<'static> {
        static TEST_JSON: &str = r#"
            {
              "foo": {
                "bar": "val"
              },
              "baz": [1, 2, 3, 4, 5],
              "other": 42
            }
        "#;

        serde_json::from_str::<Value<'static>>(TEST_JSON)
            .expect("hardcoded test json")
    }

    /// Creates a nested test JSON object for unit tests.
    /// This JSON object contains:
    /// ```json
    /// {
    ///   "nested": {
    ///     "a": {
    ///       "b": {
    ///         "c": "target"
    ///       }
    ///     }
    ///   }
    /// }
    /// ```
    fn create_nested_test_json() -> Value<'static> {
        static TEST_JSON: &str = r#"
            {
              "nested": {
                "a": {
                  "b": {
                    "c": "target"
                  }
                }
              }
            }
        "#;
        serde_json::from_str::<Value<'static>>(TEST_JSON)
            .expect("hardcoded test json")
    }

    /// Creates a nested test JSON object with duplicate keys for unit tests.
    // ```json
    // {
    //   "c": {
    //     "c": {
    //        "c": "target"
    //     }
    //   }
    // }
    fn create_duplicate_key_nested_test_json() -> Value<'static> {
        static TEST_JSON: &str = r#"
            {
              "c": {
                "c": {
                   "c": "target"
                }
              }
            }
        "#;
        serde_json::from_str::<Value<'static>>(TEST_JSON)
            .expect("hardcoded test json")
    }

    /// Checks that a constructed `QueryDFA` does not contain any overlapping
    /// range transition symbols.
    fn check_no_range_overlaps(dfa: &QueryDFA) {
        let mut prev_end = 0;
        for (range, _) in &dfa.range_to_range_id {
            assert!(range.start >= prev_end, "Encounter overlapping range");
            prev_end = range.end;
        }
    }

    #[test]
    fn simple_field_sequence() {
        // Query: foo.bar
        let query = QueryBuilder::new().field("foo").field("bar").build();
        let json = create_simple_test_json();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        // Expect exactly one match at path ["foo","bar"], value = "val"
        assert_eq!(matches.len(), 1);
        assert_eq!(
            matches[0].path,
            vec![
                PathType::Field(Rc::new("foo".to_string())),
                PathType::Field(Rc::new("bar".to_string())),
            ]
        );
        assert_eq!(matches[0].value, &Value::Str(Cow::Borrowed("val")));
    }

    #[test]
    fn dfa_construction() {
        let query = QueryBuilder::new().field("foo").field("bar").build();
        let dfa = QueryDFA::from_query(&query);

        #[cfg(test)]
        println!("Constructed DFA for `{query}`:\n{dfa}");

        // Should have 3 states: start, after "foo", after "bar" (accepting)
        assert_eq!(dfa.num_states, 3);
        assert_eq!(dfa.start_state, 0);
        assert!(dfa.is_accepting_state(2));
        assert!(!dfa.is_accepting_state(0));
        assert!(!dfa.is_accepting_state(1));

        // Should have "foo" and "bar" in the alphabet
        assert!(dfa.key_to_key_id.contains_key("foo"));
        assert!(dfa.key_to_key_id.contains_key("bar"));
    }

    #[test]
    fn simple_field_disjunction() {
        // Query: foo | baz
        let query_1 = QueryBuilder::new().field("foo").build();
        let query_2 = QueryBuilder::new().field("baz").build();
        let query =
            QueryBuilder::new().disjunction(vec![query_1, query_2]).build();
        let json = create_simple_test_json();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        // Should have 2 matches
        assert_eq!(matches.len(), 2);
    }

    #[test]
    fn simple_index_access() {
        // Query: baz[1]
        let query = QueryBuilder::new().field("baz").index(1).build();
        let json = create_simple_test_json();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        // Should have 1 match
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].value, &Value::Number(2u64.into()));
    }

    #[test]
    fn nested_field_disjunction() {
        let mut json = create_nested_test_json();

        // add another field in "nested"
        if let Value::Object(ref mut root) = json
            && let Some(Value::Object(nested)) = root.get_mut("nested")
        {
            nested.insert("d", Value::Null);
        }

        // Query: nested.a.b.c | nested.d
        let query1 = QueryBuilder::new()
            .field("nested")
            .field("a")
            .field("b")
            .field("c")
            .build();
        let query2 = QueryBuilder::new().field("nested").field("d").build();
        let query =
            QueryBuilder::new().disjunction(vec![query1, query2]).build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        assert_eq!(matches.len(), 2);
        let values: Vec<&Value> = matches.iter().map(|m| m.value).collect();
        assert!(values.contains(&&Value::Null));
        assert!(values.contains(&&Value::Str(Cow::Borrowed("target"))));
    }

    #[test]
    fn simple_bounded_range() {
        let json = create_simple_test_json();
        // Query: `baz[1:4]`
        let query: Query = QueryBuilder::new().field("baz").range(1..4).build();

        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        // Expect [2, 3, 4]
        assert_eq!(matches.len(), 3);
        assert_eq!(matches[0].value, &Value::Number(2u64.into()));
        assert_eq!(matches[1].value, &Value::Number(3u64.into()));
        assert_eq!(matches[2].value, &Value::Number(4u64.into()));
    }

    #[test]
    fn simple_unbounded_range() {
        let json = create_simple_test_json();
        // Query: `baz[:]` => equivalent to `baz[*]`
        let query: Query = QueryBuilder::new().field("baz").range(..).build();

        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        // Expect [1, 2, 3, 4, 5]
        assert_eq!(matches.len(), 5);
        assert_eq!(matches[0].value, &Value::Number(1u64.into()));
        assert_eq!(matches[1].value, &Value::Number(2u64.into()));
        assert_eq!(matches[2].value, &Value::Number(3u64.into()));
        assert_eq!(matches[3].value, &Value::Number(4u64.into()));
        assert_eq!(matches[4].value, &Value::Number(5u64.into()));
    }

    #[test]
    fn simple_unbounded_start() {
        let json = create_simple_test_json();
        // Query: `baz[:2]`
        let query: Query = QueryBuilder::new().field("baz").range(..2).build();

        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        // Expect [0, 1]
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].value, &Value::Number(1u64.into()));
        assert_eq!(matches[1].value, &Value::Number(2u64.into()));
    }

    #[test]
    fn simple_unbounded_end() {
        let json = create_simple_test_json();
        // Query: `baz[2:]`
        let query: Query = QueryBuilder::new().field("baz").range(2..).build();

        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        // Expect [3, 4, 5]
        assert_eq!(matches.len(), 3);
        assert_eq!(matches[0].value, &Value::Number(3u64.into()));
        assert_eq!(matches[1].value, &Value::Number(4u64.into()));
        assert_eq!(matches[2].value, &Value::Number(5u64.into()));
    }

    #[test]
    fn simple_range_bounds_eq() {
        let json = create_simple_test_json();
        // Query: `baz[1:1]`
        let query: Query = QueryBuilder::new().field("baz").range(1..1).build();

        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        // Expect empty result set
        assert_eq!(matches.len(), 0);
    }

    #[test]
    fn simple_array_wildcard() {
        let json = create_simple_test_json();

        // Query: `baz[*]`
        let query = QueryBuilder::new().field("baz").array_wildcard().build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        // Expected [1, 2, 3, 4, 5]
        assert_eq!(matches.len(), 5);
        assert_eq!(matches[0].value, &Value::Number(1u64.into()));
        assert_eq!(matches[1].value, &Value::Number(2u64.into()));
        assert_eq!(matches[2].value, &Value::Number(3u64.into()));
        assert_eq!(matches[3].value, &Value::Number(4u64.into()));
        assert_eq!(matches[4].value, &Value::Number(5u64.into()));
    }

    #[test]
    fn simple_optional_query() {
        let json = create_simple_test_json();
        // Query: `other?`
        let query = QueryBuilder::new().field("other").optional().build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        // Expected [(root object), 42]
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].value, &json); // the root object
        assert_eq!(matches[1].value, &Value::Number(42u64.into()));
    }

    #[test]
    fn overlapping_ranges() {
        let json = create_simple_test_json();
        // Query: `baz[0:3] | baz[1:]` = `baz[0:]`
        let q1 = QueryBuilder::new().field("baz").range(..3).build();
        let q2 = QueryBuilder::new().field("baz").range(1..).build();
        let query = QueryBuilder::new().disjunction(vec![q1, q2]).build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        // Only expected matches [1, 2, 3, 4, 5]
        assert_eq!(
            5,
            matches.len(),
            "Expected: 5 matches, Actual: {} matches [{:#?}]",
            matches.len(),
            matches
        );
    }

    #[test]
    fn single_query_overlap() {
        // Query: `foo[1:5].bar[2]`
        let query = QueryBuilder::new()
            .field("foo")
            .range(1..5)
            .field("baz")
            .index(2)
            .build();

        // Build DFA and inspect constructed ranges
        let dfa = QueryDFA::from_query(&query);
        println!("Constructed DFA: {dfa}");
        check_no_range_overlaps(&dfa);
    }

    #[test]
    fn single_arraywildcard_overlap() {
        // Query: `foo[*].bar[2]`
        let query = QueryBuilder::new()
            .field("foo")
            .array_wildcard()
            .field("baz")
            .index(2)
            .build();

        // Build DFA and inspect constructed ranges
        let dfa = QueryDFA::from_query(&query);
        println!("Constructed DFA: {dfa}");
        check_no_range_overlaps(&dfa);
    }

    #[test]
    fn single_startfrom_overlap() {
        // Query: `foo[1:].bar[2]`
        let query = QueryBuilder::new()
            .field("foo")
            .range(1..)
            .field("baz")
            .index(2)
            .build();

        // Build DFA and inspect constructed ranges
        let dfa = QueryDFA::from_query(&query);
        println!("Constructed DFA: {dfa}");
        check_no_range_overlaps(&dfa);
    }

    #[test]
    fn fieldwildcard_not_recursive() {
        let json = create_nested_test_json();
        // Query: `*.c`
        let query = QueryBuilder::new().field_wildcard().field("c").build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        assert_eq!(matches.len(), 0);
    }

    #[test]
    fn single_nested_fieldwildcard_access_query() {
        let json = create_nested_test_json();
        // Query: `nested.*.*.c`
        let query = QueryBuilder::new()
            .field("nested")
            .field_wildcard()
            .field_wildcard()
            .field("c")
            .build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn fieldwildcard_access_query() {
        let json = create_nested_test_json();
        // Query: `*.*.*.c`
        let query = QueryBuilder::new()
            .field_wildcard()
            .field_wildcard()
            .field_wildcard()
            .field("c")
            .build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn kleene_same_key() {
        static KLEENE_JSON: &str = r#"
            {
              "c": {
                "c": {
                   "c": "target"
                }
              }
            }
        "#;
        let json = serde_json::from_str::<Value<'_>>(KLEENE_JSON)
            .expect("hardcoded json");

        // Query: `c*`
        let query = QueryBuilder::new().field("c").kleene_star().build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_ne!(matches.len(), 0);

        // Expected [(root object), top level c object, c1, c2]
        assert_eq!(matches.len(), 4);
        assert_eq!(matches[0].value, &json); // the root object
        assert_eq!(
            matches[1].path,
            vec![PathType::Field(Rc::from("c".to_string()))]
        );
        assert_eq!(
            matches[2].path,
            vec![
                PathType::Field(Rc::from("c".to_string())),
                PathType::Field(Rc::from("c".to_string()))
            ]
        );
        assert_eq!(
            matches[3].path,
            vec![
                PathType::Field(Rc::from("c".to_string())),
                PathType::Field(Rc::from("c".to_string())),
                PathType::Field(Rc::from("c".to_string()))
            ]
        );
    }

    #[test]
    fn fieldwildcard_nonunique_keys() {
        let json = create_duplicate_key_nested_test_json();
        // Query: `c.*.c`
        let query =
            QueryBuilder::new().field_wildcard().field("c").field("c").build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn multiple_optional_dfa() {
        let json = create_duplicate_key_nested_test_json();
        // Query: `c*.c?.c?`
        let query = QueryBuilder::new()
            .field("c")
            .kleene_star()
            .field("c")
            .optional()
            .field("c")
            .optional()
            .build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 4);
    }

    #[test]
    fn empty_query() {
        let json = create_simple_test_json();
        let query = QueryBuilder::new().build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 1); // identity
    }

    #[test]
    fn kleene_star_recursive_type() {
        let input = r#"
            {
              "type": {
                "type": "value1",
                "b": {
                  "type": "value2"
                }
              }
            }
            "#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        // Query: `**.type`
        let query = QueryBuilder::new()
            .field_wildcard()
            .kleene_star()
            .field("type")
            .build();
        let result = QueryDFA::from_query(&query).find(&json);

        assert_eq!(result.len(), 3);
    }

    #[test]
    fn get_all_array_elements_after_root_or_after_field() {
        let input = r#"
        {
          "root": [["1", "2"], ["3"]]
        }
        "#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();
        let query: Query = "**.[*]".parse().expect("failed to parse query");

        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 2);
    }

    #[test]
    fn two_field_wildcards() {
        let input = r#"
        {
          "root": {
              "foo": "bar"
          }
        }
        "#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();
        let query: Query = "*.*".parse().expect("failed to parse query");

        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn dfa_array_obj_no_fields() {
        let input = r#"
        [{
          "root": {
              "foo": "bar"
          }
        }]
        "#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        #[cfg(test)]
        println!("Input Value:\n\t{json:?}\n");

        let query: Query = "*.*".parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_eq!(matches.len(), 0);
    }

    #[test]
    fn dfa_recursive_array_indexing() {
        let input = r"[[1], [2, 3]]";
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        #[cfg(test)]
        println!("Input Value:\n\t{json:?}\n");

        let query: Query = "[*]*".parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_ne!(matches.len(), 0);

        // expect 6 total: root obj, 2 top-level array elements, 3 inner-most
        //   array elements
        assert_eq!(
            matches.len(),
            6,
            "found {} matches:\n\t{:?}",
            matches.len(),
            matches
        );
    }

    #[test]
    fn dfa_recursive_array_indexing_any_level() {
        let input = r"[[1], [2, 3]]";
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        #[cfg(test)]
        println!("Input Value:\n\t{json:?}\n");

        let query: Query =
            "**.[*]*.[*]".parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_ne!(matches.len(), 0);

        // expect 5 total: 2 top-level array elements, 3 inner-most array elements
        assert_eq!(matches.len(), 5);
    }

    #[test]
    fn dfa_simple_disjunction_group_query() {
        let input = r#"{"x": {"y": 5, "z": { "t": 2}}}"#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        #[cfg(test)]
        println!("Input Value:\n\t{json:?}\n");

        let query: Query =
            "x.(y | z.t)".parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);
        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 2);
    }

    #[test]
    fn dfa_recursive_geojson_fmt_any_fields_then_arrays() {
        let input = r#"
        {
           "type":"FeatureCollection",
           "features":[
              {
                 "geometry":{
                    "coordinates":[
                       [
                          [
                             1,
                             2
                          ]
                       ]
                    ]
                 }
              }
           ]
        }
        "#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        #[cfg(test)]
        println!("Input Value:\n\t{json:?}\n");

        let query: Query =
            "**.[*]*.[*]".parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn dfa_recursive_geojson_fmt_any_level_group() {
        let input = r#"
        {
           "type":"FeatureCollection",
           "features":[
              {
                 "geometry":{
                    "coordinates":[
                       [
                          [
                             1,
                             2
                          ]
                       ]
                    ]
                 }
              }
           ]
        }
        "#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        #[cfg(test)]
        println!("Input Value:\n\t{json:?}\n");

        let query: Query =
            "(* | [*])*.[*]".parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_ne!(matches.len(), 0);
        assert_eq!(matches.len(), 5);
    }

    // ==============================================================================
    // Quoted field matching tests — verify that quoted fields with special
    // characters actually match the corresponding JSON keys
    // ==============================================================================

    #[test]
    fn quoted_field_with_slash_matches_json_key() {
        let input = r#"{ "/activities": { "get": "list" } }"#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        let query: Query =
            r#""/activities""#.parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_eq!(matches.len(), 1);
        assert_eq!(
            matches[0].path,
            vec![PathType::Field(Rc::new("/activities".to_string()))]
        );
    }

    #[test]
    fn quoted_field_sequence_openapi_style() {
        let input = r#"
        {
          "paths": {
            "/activities": { "get": "list" },
            "/users": { "get": "list_users" }
          }
        }
        "#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        let query: Query =
            r#"paths."/activities""#.parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_eq!(matches.len(), 1);
        assert_eq!(
            matches[0].path,
            vec![
                PathType::Field(Rc::new("paths".to_string())),
                PathType::Field(Rc::new("/activities".to_string())),
            ]
        );
    }

    #[test]
    fn quoted_field_recursive_descent() {
        let input = r#"
        {
          "paths": {
            "/activities": { "get": "list" },
            "/activities/statistics": { "get": "stats" }
          }
        }
        "#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        // Use ** to recursively find the key
        let query: Query =
            r#"**."/activities""#.parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_eq!(matches.len(), 1);
        assert_eq!(
            matches[0].path,
            vec![
                PathType::Field(Rc::new("paths".to_string())),
                PathType::Field(Rc::new("/activities".to_string())),
            ]
        );
    }

    #[test]
    fn quoted_field_with_dot_matches_json_key() {
        let input = r#"{ "a.b": 42, "a": { "b": 99 } }"#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        // Quoted "a.b" should match the literal key "a.b", not the path a → b
        let query: Query = r#""a.b""#.parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].value, &Value::Number(42u64.into()));
    }

    #[test]
    fn quoted_field_with_spaces_matches_json_key() {
        let input = r#"{ "my key": "value" }"#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        let query: Query =
            r#""my key""#.parse().expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].value, &Value::Str(Cow::Borrowed("value")));
    }

    #[test]
    fn quoted_field_disjunction() {
        let input = r#"
        {
          "paths": {
            "/activities": { "get": "list" },
            "/users": { "get": "list_users" }
          }
        }
        "#;
        let json = serde_json::from_str(input)
            .with_context(|| "Failed to parse JSON")
            .unwrap();

        let query: Query = r#"paths.("/activities" | "/users")"#
            .parse()
            .expect("failed to parse query");
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_eq!(matches.len(), 2);
    }

    // ==============================================================================
    // Case-insensitive matching tests
    // ==============================================================================

    /// Helper: build a case-insensitive DFA and run it against JSON input.
    fn find_ignore_case<'a>(
        json: &'a Value<'a>,
        query: &Query,
    ) -> Vec<JSONPointer<'a>> {
        let dfa = QueryDFA::from_query_ignore_case(query);
        DFAQueryEngine::find_with_dfa(json, &dfa)
    }

    #[test]
    fn case_insensitive_basic_field() {
        let input = r#"{ "FOO": 1, "bar": 2 }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        // Lowercase query matches uppercase JSON key
        let query = QueryBuilder::new().field("foo").build();
        let matches = find_ignore_case(&json, &query);

        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].value, &Value::Number(1u64.into()));
    }

    #[test]
    fn case_insensitive_sequence() {
        let input = r#"{ "Foo": { "BAR": "found" } }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        let query = QueryBuilder::new().field("foo").field("bar").build();
        let matches = find_ignore_case(&json, &query);

        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].value, &Value::Str(Cow::Borrowed("found")));
    }

    #[test]
    fn case_insensitive_mixed_case_query() {
        let input = r#"{ "foo": { "bar": "found" } }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        // Query uses mixed case, JSON keys are lowercase
        let query = QueryBuilder::new().field("FoO").field("bAr").build();
        let matches = find_ignore_case(&json, &query);

        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].value, &Value::Str(Cow::Borrowed("found")));
    }

    #[test]
    fn case_insensitive_recursive_wildcard() {
        let input = r#"
        {
          "a": {
            "FOO": "deep"
          },
          "FOO": "shallow"
        }
        "#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        // **.foo with case-insensitive should find both "FOO" keys
        let query = QueryBuilder::new()
            .field_wildcard()
            .kleene_star()
            .field("foo")
            .build();
        let matches = find_ignore_case(&json, &query);

        assert_eq!(matches.len(), 2);
    }

    #[test]
    fn case_insensitive_disjunction_dedup() {
        let input = r#"{ "foo": 1, "bar": 2 }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        // "Foo | foo" should not produce duplicate matches — both
        // normalize to the same DFA symbol.
        let q1 = QueryBuilder::new().field("Foo").build();
        let q2 = QueryBuilder::new().field("foo").build();
        let query = QueryBuilder::new().disjunction(vec![q1, q2]).build();
        let matches = find_ignore_case(&json, &query);

        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].value, &Value::Number(1u64.into()));
    }

    // ==============================================================================
    // Bounded determinization
    // ==============================================================================

    /// Build the classic exponential-blowup query `(a|b)*.a.(a|b)^n`,
    /// which determinizes to 2^(n+1) + 1 DFA states.
    fn pathological_query(n: usize) -> Query {
        let mut q = String::from("(a|b)*.a");
        for _ in 0..n {
            q.push_str(".(a|b)");
        }
        q.parse().expect("valid query")
    }

    #[test]
    fn bounded_build_rejects_exponential_query() {
        let query = pathological_query(8); // 513 states unbounded
        let result = QueryDFA::from_query_bounded(&query, 100);
        assert_eq!(result.unwrap_err(), StateLimitExceeded { limit: 100 });
    }

    #[test]
    fn bounded_build_exact_boundary() {
        // 513 states unbounded: a budget of exactly 513 must succeed, and
        // 512 must fail (budget n permits at most n states).
        let query = pathological_query(8);
        assert!(QueryDFA::from_query_bounded(&query, 513).is_ok());
        assert!(QueryDFA::from_query_bounded(&query, 512).is_err());
    }

    #[test]
    fn bounded_build_zero_budget_always_fails() {
        let simple: Query = "a".parse().expect("valid query");
        assert!(QueryDFA::from_query_bounded(&simple, 0).is_err());

        // The empty query's one-state fast path must honor the budget too.
        let empty: Query = "".parse().expect("valid query");
        assert!(QueryDFA::from_query_bounded(&empty, 0).is_err());
        assert!(QueryDFA::from_query_bounded(&empty, 1).is_ok());
    }

    #[test]
    fn bounded_str_constructor_reports_both_error_kinds() {
        assert!(matches!(
            QueryDFA::from_query_str_bounded("unclosed\"", 1000),
            Err(QueryCompileError::Parse(_))
        ));
        let mut q = String::from("(a|b)*.a");
        for _ in 0..8 {
            q.push_str(".(a|b)");
        }
        assert!(matches!(
            QueryDFA::from_query_str_bounded(&q, 100),
            Err(QueryCompileError::StateLimit(_))
        ));
        assert!(QueryDFA::from_query_str_bounded("users[*].name", 100).is_ok());
    }

    #[test]
    fn bounded_build_succeeds_within_budget() {
        let query = pathological_query(8);
        let dfa = QueryDFA::from_query_bounded(&query, 1000)
            .expect("513 states fit in a 1000-state budget");
        assert_eq!(dfa.num_states, 513);

        // The bounded DFA behaves identically to the unbounded one.
        let json: Value =
            serde_json::from_str(r#"{"a": {"a": {"a": 1}}}"#).expect("json");
        let unbounded = QueryDFA::from_query(&query);
        assert_eq!(dfa.find(&json).len(), unbounded.find(&json).len());
    }

    #[test]
    fn bounded_build_ignore_case_respects_budget() {
        let query = pathological_query(8);
        let result = QueryDFA::from_query_bounded_ignore_case(&query, 100);
        assert!(result.is_err());
        assert!(QueryDFA::from_query_bounded_ignore_case(&query, 1000).is_ok());
    }

    #[test]
    fn bounded_build_normal_query_unaffected() {
        let query: Query = "users.[*].name".parse().expect("valid query");
        let json: Value = serde_json::from_str(
            r#"{"users": [{"name": "a"}, {"name": "b"}]}"#,
        )
        .expect("json");
        let dfa = QueryDFA::from_query_bounded(&query, 1 << 20)
            .expect("simple query is far below any realistic budget");
        assert_eq!(dfa.find(&json).len(), 2);
    }

    #[test]
    fn usize_max_index_matches_nothing_without_panic() {
        // [usize::MAX] used to compute idx + 1, panicking in debug builds
        // and silently wrapping to an inverted range in release. An element
        // at that index cannot exist, so the query must simply match
        // nothing.
        let input = r#"{ "arr": [1, 2, 3] }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        let query = format!("arr.[{}]", usize::MAX);
        let dfa = QueryDFA::from_query_str(&query).expect("valid query");
        assert_eq!(dfa.find(&json).len(), 0);

        // Sanity: a normal index on the same document still matches.
        let dfa = QueryDFA::from_query_str("arr.[2]").expect("valid query");
        assert_eq!(dfa.find(&json).len(), 1);
    }

    #[test]
    fn usize_max_index_alongside_real_range() {
        // The empty (MAX, MAX) label must not inherit or overlap any real
        // range symbol: only the [0:2] branch of the disjunction matches.
        let input = r#"{ "arr": [10, 20, 30] }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        let query = format!("arr.([{}] | [0:2])", usize::MAX);
        let dfa = QueryDFA::from_query_str(&query).expect("valid query");
        let matches = dfa.find(&json);

        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].value, &Value::Number(10u64.into()));
        assert_eq!(matches[1].value, &Value::Number(20u64.into()));
    }

    #[test]
    fn case_insensitive_non_ascii_uppercase_key() {
        // Guards the allocation-free fast path in `get_field_symbol_id`:
        // non-ASCII uppercase document keys must still be lowercased before
        // lookup ('É' is not ASCII, so the byte-level check alone must not
        // route it to the direct probe).
        let input = r#"{ "ÉCOLE": 1, "école": 2 }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        let query = QueryBuilder::new().field("école").build();
        let matches = find_ignore_case(&json, &query);

        assert_eq!(matches.len(), 2);
    }

    #[test]
    fn case_insensitive_lowercase_ascii_key_direct_probe() {
        // Lowercase-ASCII document keys take the no-allocation direct probe;
        // they must still match an uppercase query (normalized at build).
        let input = r#"{ "name": "Ada" }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        let query = QueryBuilder::new().field("NAME").build();
        let matches = find_ignore_case(&json, &query);

        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn matched_path_reuses_interned_key() {
        // The path element for a case-sensitive Field match should share the
        // interned alphabet string rather than allocating per match.
        let input = r#"{ "foo": [ {"x": 1}, {"x": 2} ] }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        let dfa = QueryDFA::from_query_str("foo.[*].x").expect("valid query");
        let matches = DFAQueryEngine::find_with_dfa(&json, &dfa);

        assert_eq!(matches.len(), 2);
        for m in &matches {
            match (&m.path[0], &m.path[2]) {
                (PathType::Field(foo), PathType::Field(x)) => {
                    assert_eq!(foo.as_str(), "foo");
                    assert_eq!(x.as_str(), "x");
                    // Interned: strong count > 1 because the alphabet holds
                    // the same Rc.
                    assert!(Rc::strong_count(foo) > 1);
                }
                other => panic!("unexpected path shape: {other:?}"),
            }
        }
    }

    #[test]
    fn case_insensitive_from_query_str() {
        let input = r#"{ "Foo": { "BAR": "found" } }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        let dfa = QueryDFA::from_query_str_ignore_case("foo.bar")
            .expect("valid query");
        let matches = DFAQueryEngine::find_with_dfa(&json, &dfa);

        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].value, &Value::Str(Cow::Borrowed("found")));
    }

    #[test]
    fn case_sensitive_default_unchanged() {
        let input = r#"{ "FOO": 1, "foo": 2 }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");

        // Case-sensitive (default) should only match exact case
        let query = QueryBuilder::new().field("foo").build();
        let matches: Vec<JSONPointer> =
            QueryDFA::from_query(&query).find(&json);

        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].value, &Value::Number(2u64.into()));
    }

    // ==============================================================================
    // Early exit / bounded search
    // ==============================================================================

    #[test]
    fn find_limited_returns_prefix_of_find() {
        let input = r#"{ "users": [
            {"name": "a"}, {"name": "b"}, {"name": "c"}, {"name": "d"}
        ]}"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");
        let dfa =
            QueryDFA::from_query_str("users.[*].name").expect("valid query");

        let all = dfa.find(&json);
        assert_eq!(all.len(), 4);

        for limit in 0..=5 {
            let limited = dfa.find_limited(&json, limit);
            assert_eq!(limited.len(), limit.min(4), "limit {limit}");
            // Same matches, same document order.
            for (l, a) in limited.iter().zip(&all) {
                assert_eq!(l.path, a.path);
                assert_eq!(l.value, a.value);
            }
        }
    }

    #[test]
    fn for_each_match_break_stops_traversal() {
        let input = r#"{ "users": [
            {"name": "a"}, {"name": "b"}, {"name": "c"}
        ]}"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");
        let dfa =
            QueryDFA::from_query_str("users.[*].name").expect("valid query");

        // The visitor must not be invoked again after it breaks.
        let mut calls = 0;
        let flow = dfa.for_each_match(&json, |_| {
            calls += 1;
            ControlFlow::Break(())
        });
        assert_eq!(calls, 1, "visitor must not be called after Break");
        assert!(flow.is_break(), "early stop must surface to the caller");
    }

    #[test]
    fn for_each_match_continue_visits_all() {
        let input = r#"{ "a": 1, "b": 2, "c": 3 }"#;
        let json: Value = serde_json::from_str(input).expect("hardcoded json");
        let dfa = QueryDFA::from_query_str("*").expect("valid query");

        let mut calls = 0;
        let flow: ControlFlow<()> = dfa.for_each_match(&json, |_| {
            calls += 1;
            ControlFlow::Continue(())
        });
        assert_eq!(calls, 3);
        assert!(flow.is_continue(), "full search must report Continue");
    }
}

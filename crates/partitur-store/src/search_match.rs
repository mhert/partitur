//! Matching a query against one session's search file, and ranking the session by its best
//! match.
//!
//! A query is split into words, and a word matches a word of a message when that word starts
//! with it. A word of four to seven letters may also match with one typo and a longer word with
//! two, where a typo is a letter missing, added, changed or swapped with its neighbour, and the
//! word is compared with the closest start of the message's word; a match may also be asked for
//! without typos. A session is found when each word of the query matches somewhere in it. It
//! ranks best when the whole query stands in one message as a phrase that starts at a word,
//! next when every word matches in one message, and last when the words are spread over several
//! messages. Among the messages of one tier the one with the fewest words matched by typo is
//! chosen, then a prompt of the user over the rest, then the earliest. The snippet is that
//! message's text, cut to [`SNIPPET_CHARS`] chars around its first match.
//!
//! Matching is kept cheap for the many sessions and messages that do not match. A file is
//! first checked as a whole for each word, which it must hold as text or match with a typo
//! somewhere, before its messages are ranked one by one; a message that holds none of the words
//! that need an exact match is not split into words; and a word of a message is compared by
//! typo only when it is long enough and lacks no more of the query word's letters than typos
//! are allowed.

use partitur_core::{HitRank, MatchTier};

use crate::search_text::{covered, decode};

/// The most chars a snippet shows of the line it comes from, besides the `…` marking a cut.
pub const SNIPPET_CHARS: usize = 90;

/// How many chars of a line a snippet shows before its first match, where the line has them.
const SNIPPET_LEAD: usize = 30;

/// A query the session search looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Query {
    /// The whole query in lower case, its runs of white space collapsed to one space.
    pub(crate) phrase: String,
    /// The words of the query in lower case: its runs of letters and digits.
    pub(crate) words: Vec<String>,
}

impl Query {
    /// The query `raw` asks for, or `None` when it holds no word.
    pub(crate) fn parse(raw: &str) -> Option<Query> {
        let lower = raw.to_lowercase();
        let phrase = lower.split_whitespace().collect::<Vec<_>>().join(" ");
        let words: Vec<String> = lower
            .split(|letter: char| !letter.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect();
        (!words.is_empty()).then_some(Query { phrase, words })
    }
}

/// How many typos `word` may carry and still match: none below four chars, one up to seven
/// and two from eight.
pub(crate) fn typo_budget(word: &str) -> usize {
    match word.chars().count() {
        0..4 => 0,
        4..8 => 1,
        _ => 2,
    }
}

/// The rank of the session whose search file is `file` against `query`, with a snippet of
/// its best line; `None` when some word of the query matches nowhere in it, or when the file
/// does not start with a header line of its format. Words match with typos only where `typos` is set.
pub(crate) fn best_match(query: &Query, file: &str, typos: bool) -> Option<(HitRank, String)> {
    let (header, body) = file.split_once('\n').unwrap_or((file, ""));
    covered(header.as_bytes())?;
    let mut matcher = Matcher::new(query, typos);
    if !matcher.may_cover(body) {
        return None;
    }
    let mut best: Option<Best<'_>> = None;
    let mut spread = Spread::new(query.words.len());
    for line in body.lines() {
        let mut letters = line.chars();
        let Some(kind) = letters.next() else {
            continue;
        };
        if letters.next() != Some(' ') {
            continue;
        }
        let text = letters.as_str();
        let prompt = kind == 'U';
        let covered = matcher.cover(text);
        spread.add(covered, prompt, text);
        if covered.iter().all(Option::is_some) {
            let tier = if holds_phrase(text, &query.phrase) {
                MatchTier::Phrase
            } else {
                MatchTier::OneMessage
            };
            let typos = covered
                .iter()
                .flatten()
                .filter(|found| !found.exact)
                .count();
            let at = covered.iter().flatten().map(|found| found.at).min();
            let candidate = Best {
                key: (tier, typos, !prompt),
                text,
                at: at.unwrap_or_default(),
            };
            if best.as_ref().is_none_or(|old| candidate.key < old.key) {
                best = Some(candidate);
            }
        }
    }
    if let Some(best) = best {
        let (tier, typos, not_prompt) = best.key;
        let rank = HitRank {
            tier,
            typos: typos > 0,
            in_prompt: !not_prompt,
        };
        return Some((rank, snippet(best.text, best.at)));
    }
    spread.rank()
}

/// Whether the encoded line `text` holds `phrase` starting at a word: at the start of the
/// line or after a char that is not a letter or digit, where an escape counts as the char it
/// stands for.
///
/// Occurrences may overlap, so every char is tried as the start of one.
fn holds_phrase(text: &str, phrase: &str) -> bool {
    text.char_indices().any(|(at, _)| {
        text.get(at..).is_some_and(|rest| rest.starts_with(phrase))
            && starts_word(text.get(..at).unwrap_or_default())
    })
}

/// Whether a word may start right after the encoded text `before`: it is empty, ends in a
/// char that is not a letter or digit, or ends in the letter of an escape.
fn starts_word(before: &str) -> bool {
    let mut letters = before.chars().rev();
    match letters.next() {
        Some(last) if last.is_alphanumeric() => {
            letters.take_while(|&letter| letter == '\\').count() % 2 == 1
        }
        _ => true,
    }
}

/// The best line of a session that matches every word, with its sort key: its tier, the
/// number of words it matched by typo and whether it is not a prompt.
struct Best<'a> {
    key: (MatchTier, usize, bool),
    text: &'a str,
    at: usize,
}

/// A word of the query found in a line: whether it matched without a typo, and the position
/// of the matching token among the chars of the line's decoded text.
#[derive(Debug, Clone, Copy)]
struct Found {
    exact: bool,
    at: usize,
}

/// A line where the first word of the query matched: its text and the position of the match.
#[derive(Clone, Copy)]
struct Place<'a> {
    text: &'a str,
    at: usize,
}

/// The first lines where the first word of the query matched in some way, any line and a
/// prompt.
#[derive(Default)]
struct Firsts<'a> {
    any: Option<Place<'a>>,
    prompt: Option<Place<'a>>,
}

impl<'a> Firsts<'a> {
    fn add(&mut self, place: Place<'a>, prompt: bool) {
        self.any.get_or_insert(place);
        if prompt {
            self.prompt.get_or_insert(place);
        }
    }
}

/// What the lines of a session cover together, for a match spread over several lines.
struct Spread<'a> {
    /// Per word of the query: whether some line matched it exactly, and by typo.
    exact: Vec<bool>,
    typo: Vec<bool>,
    /// Where the first word matched exactly, and where by typo.
    first_exact: Firsts<'a>,
    first_typo: Firsts<'a>,
}

impl<'a> Spread<'a> {
    fn new(words: usize) -> Self {
        Self {
            exact: vec![false; words],
            typo: vec![false; words],
            first_exact: Firsts::default(),
            first_typo: Firsts::default(),
        }
    }

    fn add(&mut self, covered: &[Option<Found>], prompt: bool, text: &'a str) {
        for ((found, exact), typo) in covered.iter().zip(&mut self.exact).zip(&mut self.typo) {
            match found {
                Some(found) if found.exact => *exact = true,
                Some(_) => *typo = true,
                None => {}
            }
        }
        if let Some(Some(found)) = covered.first() {
            let place = Place { text, at: found.at };
            if found.exact {
                self.first_exact.add(place, prompt);
            } else {
                self.first_typo.add(place, prompt);
            }
        }
    }

    /// The rank and snippet of a session whose lines cover every word only together.
    fn rank(self) -> Option<(HitRank, String)> {
        let covered = self.exact.iter().zip(&self.typo).all(|(e, t)| *e || *t);
        if !covered {
            return None;
        }
        let firsts = if self.first_exact.any.is_some() {
            self.first_exact
        } else {
            self.first_typo
        };
        let place = firsts.prompt.or(firsts.any)?;
        let rank = HitRank {
            tier: MatchTier::Spread,
            typos: self.exact.contains(&false),
            in_prompt: firsts.prompt.is_some(),
        };
        Some((rank, snippet(place.text, place.at)))
    }
}

/// A run of letters and digits in a line: its text and its position among the chars of the
/// line's decoded text.
#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    at: usize,
}

/// The working state of one [`best_match`]: the query's words and the buffers every line
/// reuses.
struct Matcher<'q, 'a> {
    words: Vec<Word<'q>>,
    tokens: Vec<Token<'a>>,
    covered: Vec<Option<Found>>,
    letters: Vec<char>,
    rows: Rows,
}

/// A word of the query with its chars, typo budget and [`letter_set`].
struct Word<'q> {
    text: &'q str,
    letters: Vec<char>,
    budget: usize,
    set: u64,
}

impl<'q> Word<'q> {
    fn new(text: &'q str) -> Self {
        Self {
            text,
            letters: text.chars().collect(),
            budget: typo_budget(text),
            set: letter_set(text.chars()),
        }
    }

    /// Whether the token `token` may match the word within its budget, as far as the letters
    /// of the token's prefix tell: the closest prefix is at most as long as the word and its
    /// budget, and each typo puts back at most one letter of the word that the prefix lacks.
    fn may_match(&self, token: &str) -> bool {
        let prefix = letter_set(token.chars().take(self.letters.len() + self.budget));
        let lacking = (self.set & !prefix).count_ones();
        usize::try_from(lacking).is_ok_and(|lacking| lacking <= self.budget)
    }
}

/// The set of `letters` as a bit per letter, where letters may share a bit: a cheap test for
/// letters that are surely absent.
fn letter_set(letters: impl Iterator<Item = char>) -> u64 {
    letters.fold(0, |set, letter| set | 1u64.rotate_left(u32::from(letter)))
}

impl<'q, 'a> Matcher<'q, 'a> {
    /// The matcher of `query`, whose words match with typos only where `typos` is set.
    fn new(query: &'q Query, typos: bool) -> Self {
        Self {
            words: query
                .words
                .iter()
                .map(|word| Word {
                    budget: if typos { typo_budget(word) } else { 0 },
                    ..Word::new(word)
                })
                .collect(),
            tokens: Vec::new(),
            covered: Vec::with_capacity(query.words.len()),
            letters: Vec::new(),
            rows: Rows::default(),
        }
    }

    /// Whether every word of the query may match somewhere in the lines `body`: the text
    /// holds it, which a match without a typo needs, or it matches some token with a typo.
    /// Most sessions lack some word, and this tells so without going through their lines; the
    /// words the text does not hold are looked for by typo in one pass over its tokens.
    fn may_cover(&mut self, body: &'a str) -> bool {
        let Self {
            words,
            letters,
            rows,
            ..
        } = self;
        let mut pending: Vec<&Word<'q>> = words
            .iter()
            .filter(|word| !body.contains(word.text))
            .collect();
        if pending.iter().any(|word| word.budget == 0) {
            return false;
        }
        let mut tokens = Tokens::new(body);
        while !pending.is_empty() {
            let Some(token) = tokens.next() else {
                return false;
            };
            pending.retain(|word| !typo_token(word, token.text, letters, rows));
        }
        true
    }

    /// Per word of the query, how it matched in the line `text`, if at all; an exact match is
    /// preferred over a typo.
    ///
    /// A word the line does not hold cannot match it without a typo, so a line that holds no
    /// word without a typo budget is not split into tokens at all.
    fn cover(&mut self, text: &'a str) -> &[Option<Found>] {
        self.covered.clear();
        let mut tokenized = false;
        for word in &self.words {
            let held = text.contains(word.text);
            if !held && word.budget == 0 {
                self.covered.push(None);
                continue;
            }
            if !tokenized {
                self.tokens.clear();
                self.tokens.extend(Tokens::new(text));
                tokenized = true;
            }
            let exact = if held {
                self.tokens
                    .iter()
                    .find(|token| token.text.starts_with(word.text))
                    .map(|token| Found {
                        exact: true,
                        at: token.at,
                    })
            } else {
                None
            };
            let found = exact.or_else(|| {
                typo_match(
                    word,
                    self.tokens.iter().copied(),
                    &mut self.letters,
                    &mut self.rows,
                )
                .map(|at| Found { exact: false, at })
            });
            self.covered.push(found);
        }
        &self.covered
    }
}

/// The position of the first token `word` matches with a typo within its budget.
fn typo_match<'a>(
    word: &Word<'_>,
    mut tokens: impl Iterator<Item = Token<'a>>,
    letters: &mut Vec<char>,
    rows: &mut Rows,
) -> Option<usize> {
    if word.budget == 0 {
        return None;
    }
    tokens.find_map(|token| typo_token(word, token.text, letters, rows).then_some(token.at))
}

/// Whether `word` matches the token `token` with at most as many typos as its budget.
fn typo_token(word: &Word<'_>, token: &str, letters: &mut Vec<char>, rows: &mut Rows) -> bool {
    // A token has at least as many bytes as chars, so too few bytes rule it out at once.
    if token.len() < word.letters.len().saturating_sub(word.budget) {
        return false;
    }
    if !word.may_match(token) {
        return false;
    }
    letters.clear();
    letters.extend(token.chars());
    osa_prefix_distance(&word.letters, letters, word.budget, rows) <= word.budget
}

/// The tokens of the encoded text `text`, one after the other. An escape (`\` and the letter
/// after it) separates tokens and counts as the one char it stands for.
struct Tokens<'a> {
    text: &'a str,
    letters: std::str::CharIndices<'a>,
    /// The position among the chars of the decoded text of the next char.
    at: usize,
}

impl<'a> Tokens<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            letters: text.char_indices(),
            at: 0,
        }
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        let mut start: Option<(usize, usize)> = None;
        while let Some((offset, letter)) = self.letters.next() {
            let at = self.at;
            self.at += 1;
            if letter.is_alphanumeric() {
                start.get_or_insert((offset, at));
                continue;
            }
            if letter == '\\' {
                self.letters.next();
            }
            if let Some((from, at)) = start {
                return self.text.get(from..offset).map(|text| Token { text, at });
            }
        }
        start.and_then(|(from, at)| self.text.get(from..).map(|text| Token { text, at }))
    }
}

/// The three rows of the distance table [`osa_prefix_distance`] keeps: the row two above, the
/// row above and the current one.
#[derive(Default)]
struct Rows {
    two: Vec<usize>,
    one: Vec<usize>,
    current: Vec<usize>,
}

/// The optimal-string-alignment distance between `word` and the closest prefix of `token`
/// whose length lies within `budget` of the word's: the fewest letters missing, added, changed
/// or swapped with a neighbour that turn one into the other. `usize::MAX` when the token has
/// no prefix that long, or as soon as a whole row of the table exceeds `budget`, since no later
/// row can then come back within it.
fn osa_prefix_distance(word: &[char], token: &[char], budget: usize, rows: &mut Rows) -> usize {
    let width = token.len().min(word.len() + budget);
    let Rows { two, one, current } = rows;
    one.clear();
    one.extend(0..=width);
    for (row, &letter) in word.iter().enumerate() {
        let letter_before = row.checked_sub(1).and_then(|before| word.get(before));
        current.clear();
        current.push(row + 1);
        for (column, &other) in token.iter().take(width).enumerate() {
            let cell = |cells: &[usize], at: usize| cells.get(at).copied().unwrap_or_default();
            let mut distance = (cell(one, column + 1) + 1)
                .min(cell(current, column) + 1)
                .min(cell(one, column) + usize::from(letter != other));
            let other_before = column.checked_sub(1).and_then(|before| token.get(before));
            if letter_before == Some(&other) && other_before == Some(&letter) {
                distance = distance.min(cell(two, column - 1) + 1);
            }
            current.push(distance);
        }
        if current.iter().all(|&distance| distance > budget) {
            return usize::MAX;
        }
        std::mem::swap(two, one);
        std::mem::swap(one, current);
    }
    one.get(word.len().saturating_sub(budget)..)
        .and_then(|cells| cells.iter().min().copied())
        .unwrap_or(usize::MAX)
}

/// The decoded `text` of a line with its newlines as spaces, cut to [`SNIPPET_CHARS`] chars
/// that start [`SNIPPET_LEAD`] chars before the char at `at`, or earlier to fill the window at
/// the end of the line. A `…` marks each end that was cut.
fn snippet(text: &str, at: usize) -> String {
    let decoded = decode(text).replace('\n', " ");
    let total = decoded.chars().count();
    let start = at
        .saturating_sub(SNIPPET_LEAD)
        .min(total.saturating_sub(SNIPPET_CHARS));
    let mut snippet = String::new();
    if start > 0 {
        snippet.push('…');
    }
    snippet.extend(decoded.chars().skip(start).take(SNIPPET_CHARS));
    if start + SNIPPET_CHARS < total {
        snippet.push('…');
    }
    snippet
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;
    use crate::search_text::header;

    fn search(query: &str, lines: &str) -> Option<(HitRank, String)> {
        let query = Query::parse(query).unwrap();
        best_match(&query, &format!("{}\n{lines}", header(0)), true)
    }

    fn rank(tier: MatchTier, typos: bool, in_prompt: bool) -> HitRank {
        HitRank {
            tier,
            typos,
            in_prompt,
        }
    }

    fn found(query: &str, lines: &str) -> bool {
        search(query, lines).is_some()
    }

    #[test]
    fn a_query_without_words_finds_nothing() {
        assert_eq!(Query::parse("  --- "), None);
        assert_eq!(Query::parse(""), None);
    }

    #[test]
    fn a_query_is_lowercased_into_a_phrase_and_words() {
        assert_eq!(
            Query::parse("  Fix\tthe   CORS-Headers "),
            Some(Query {
                phrase: "fix the cors-headers".into(),
                words: vec!["fix".into(), "the".into(), "cors".into(), "headers".into()],
            })
        );
    }

    #[test]
    fn typo_budget_grows_with_the_word() {
        assert_eq!(typo_budget("abc"), 0);
        assert_eq!(typo_budget("abcd"), 1);
        assert_eq!(typo_budget("abcdefg"), 1);
        assert_eq!(typo_budget("abcdefgh"), 2);
        assert_eq!(typo_budget("äöüß"), 1);
    }

    #[test]
    fn words_match_in_any_order_and_across_messages() {
        let (found, snippet) = search("cors nginx", "U set up nginx\nA cors headers done").unwrap();

        assert_eq!(found, rank(MatchTier::Spread, false, false));
        assert_eq!(snippet, "cors headers done");
    }

    #[test]
    fn all_words_in_one_message_beat_spread() {
        let (found, snippet) =
            search("nginx cors", "U nginx please\nA cors\nA cors for nginx").unwrap();

        assert_eq!(found, rank(MatchTier::OneMessage, false, false));
        assert_eq!(snippet, "cors for nginx");
    }

    #[test]
    fn the_phrase_beats_one_message() {
        let lines = "U headers and cors\nA fixed the cors headers";

        assert_eq!(
            search("cors headers", lines).unwrap(),
            (
                rank(MatchTier::Phrase, false, false),
                "fixed the cors headers".to_owned()
            )
        );
        assert_eq!(
            search("headers cors", lines).unwrap(),
            (
                rank(MatchTier::OneMessage, false, true),
                "headers and cors".to_owned()
            )
        );
    }

    #[test]
    fn a_phrase_needs_every_word_covered() {
        let (found, _) = search("ors head", "A cors headers\nA ors heads").unwrap();

        assert_eq!(found.tier, MatchTier::Phrase);
        assert_eq!(search("ors head", "A cors headers"), None);
    }

    #[test]
    fn overlapping_occurrences_of_a_phrase_are_each_tried() {
        let (found, _) = search("go go", "A ago go go").unwrap();
        assert_eq!(found.tier, MatchTier::Phrase);
    }

    #[test]
    fn a_phrase_must_start_at_a_word() {
        let (found, _) = search("ors head", "A cors headers ors").unwrap();
        assert_eq!(found.tier, MatchTier::OneMessage);

        let (found, _) = search("ors head", "A cors headers ors heads").unwrap();
        assert_eq!(found.tier, MatchTier::Phrase);
        let (found, _) = search("ors head", "A ors heads").unwrap();
        assert_eq!(found.tier, MatchTier::Phrase);
        let (found, _) = search("ors head", "A x\\nors heads").unwrap();
        assert_eq!(found.tier, MatchTier::Phrase);
        let (found, _) = search("ors head", "A ors x\\\\nors heads").unwrap();
        assert_eq!(found.tier, MatchTier::OneMessage);
    }

    #[test]
    fn a_word_matches_a_word_start_not_its_inside() {
        assert!(found("migr", "A the migration ran"));
        assert!(!found("gration", "A the migration ran"));
    }

    #[test]
    fn a_typo_matches_within_the_budget() {
        let (found, _) = search("migartion", "A the migration ran").unwrap();
        assert_eq!(found, rank(MatchTier::OneMessage, true, false));
        assert!(super::tests::found("migartio", "A all migrations ran"));
        assert!(super::tests::found("nginz", "A nginx"));
        assert!(!super::tests::found("ngi", "A nfi"));
    }

    #[test]
    fn a_typo_stays_within_the_budget() {
        assert!(!found("ngizz", "A nginx"));
        assert!(found("abcdefxx", "A abcdefgh"));
        assert!(!found("abcdexxx", "A abcdefgh"));
    }

    #[test]
    fn a_word_may_lose_or_gain_as_many_letters_as_its_budget() {
        // One letter more than the token, at budget 1.
        assert!(found("nginxs", "A nginx"));
        // Two letters more, at budget 1.
        assert!(!found("nginxss", "A nginx"));
        // One letter less inside the word, which then matches a longer prefix.
        assert!(found("ngnx", "A nginx"));
        // Two letters more than the token, at budget 2.
        assert!(found("abcdefghij", "A abcdefgh"));
        assert!(!found("abcdefghijk", "A abcdefgh"));
    }

    #[test]
    fn without_typos_only_word_starts_match() {
        let query = Query::parse("migration nginx").unwrap();
        let file = format!("{}\nA migartion nginx\nU migrations", header(0));

        let (found, snippet) = best_match(&query, &file, false).unwrap();
        assert_eq!(found, rank(MatchTier::Spread, false, true));
        assert_eq!(snippet, "migrations");
        assert_eq!(
            best_match(&query, &format!("{}\nA migartion nginx", header(0)), false),
            None
        );
    }

    #[test]
    fn a_swapped_pair_counts_as_one_typo() {
        assert!(!found("teh", "A the"));
        let (found, _) = search("cosr", "A cors").unwrap();
        assert_eq!(found, rank(MatchTier::OneMessage, true, false));
        assert!(super::tests::found("abcdefhg", "A abcdefgh"));
        assert!(super::tests::found("bacdfegh", "A abcdefgh"));
    }

    #[test]
    fn a_token_lacking_more_letters_than_the_budget_cannot_match() {
        let word = Word::new("kubernetes");

        assert!(word.may_match("kubernetes"));
        assert!(word.may_match("kubexxxtes"));
        assert!(!word.may_match("kuxxxxxtes"));
        // Only the prefix the word may match counts.
        assert!(!word.may_match("kuxxxxxtesxxbrn"));
        assert!(word.may_match("kuxxxxxtesbrn"));
        assert!(!Word::new("nginx").may_match("zzzzz"));
    }

    #[test]
    fn a_body_lacking_some_word_cannot_be_covered() {
        let query = Query::parse("cors nginz ab").unwrap();
        let mut matcher = Matcher::new(&query, true);

        assert!(matcher.may_cover("A cors\nU nginx\nA ab"));
        assert!(matcher.may_cover("U nginx abc\nA corsets"));
        assert!(!matcher.may_cover("A cors\nA ab"));
        assert!(!matcher.may_cover("A cors nginx"));
        assert!(!matcher.may_cover(""));

        // Two words found only by typo, in one pass.
        let query = Query::parse("corz nginz").unwrap();
        let mut matcher = Matcher::new(&query, true);
        assert!(matcher.may_cover("A nginx\nU cors"));
        assert!(!matcher.may_cover("A cors"));
    }

    #[test]
    fn letter_sets_tell_letters_apart() {
        assert_eq!(letter_set("".chars()), 0);
        assert_ne!(letter_set("a".chars()), letter_set("b".chars()));
        assert_eq!(letter_set("ab".chars()), letter_set("ba".chars()));
        assert_eq!(
            letter_set("ab".chars()),
            letter_set("a".chars()) | letter_set("b".chars())
        );
    }

    #[test]
    fn the_prefix_distance_is_the_closest_prefix_within_the_window() {
        let distance = |word: &str, token: &str, budget: usize| {
            let word: Vec<char> = word.chars().collect();
            let token: Vec<char> = token.chars().collect();
            osa_prefix_distance(&word, &token, budget, &mut Rows::default())
        };

        assert_eq!(distance("cors", "cors", 1), 0);
        assert_eq!(distance("cosr", "corsets", 1), 1);
        assert_eq!(distance("ngnx", "nginx", 1), 1);
        assert_eq!(distance("abc", "xyz", 0), usize::MAX);
        assert_eq!(distance("ab", "ba", 1), 1);
        assert_eq!(distance("xabcd", "abcd", 1), 1);
        assert_eq!(distance("abcd", "ba", 1), usize::MAX);
        // A longer prefix of the token would be closer, but it lies beyond the window.
        assert_eq!(distance("abcdefgh", "axbxcxdefgh", 2), usize::MAX);
        // A row at the budget goes on, and a later row may still end within it.
        assert_eq!(distance("abxd", "abcd", 1), 1);
        assert_eq!(distance("abcdefgh", "abxyefgh", 2), 2);
    }

    #[test]
    fn a_session_without_some_word_is_not_found() {
        assert_eq!(search("cors nginx", "U cors\nA cors again"), None);
    }

    #[test]
    fn a_file_without_the_header_finds_nothing() {
        let query = Query::parse("cors").unwrap();

        assert_eq!(best_match(&query, "partitur-search 0\nA cors", true), None);
        assert_eq!(best_match(&query, "partitur-search 1\nA cors", true), None);
        assert_eq!(best_match(&query, "", true), None);
        let current = format!("{}\nA cors", header(123));
        assert!(best_match(&query, &current, true).is_some());
    }

    #[test]
    fn lines_without_a_kind_are_skipped() {
        assert_eq!(search("cors", "\nAcors\nA"), None);
        assert!(found("cors", "\nA cors"));
    }

    #[test]
    fn fewer_typo_words_beat_a_prompt() {
        let (found, snippet) = search(
            "migration nginx",
            "U migartion nginx\nA migration and nginx",
        )
        .unwrap();

        assert_eq!(found, rank(MatchTier::OneMessage, false, false));
        assert_eq!(snippet, "migration and nginx");
    }

    #[test]
    fn a_line_with_one_typo_beats_one_with_two() {
        let (found, snippet) =
            search("migration nginx", "A migartion ngimx\nA migartion nginx").unwrap();

        assert_eq!(found, rank(MatchTier::OneMessage, true, false));
        assert_eq!(snippet, "migartion nginx");
    }

    #[test]
    fn a_prompt_match_ranks_its_session_higher() {
        let (found, snippet) = search("cors nginx", "A cors and nginx\nU nginx with cors").unwrap();

        assert_eq!(found, rank(MatchTier::OneMessage, false, true));
        assert_eq!(snippet, "nginx with cors");
    }

    #[test]
    fn the_earliest_of_equal_lines_wins() {
        let (_, snippet) = search("cors nginx", "A cors nginx one\nA cors nginx two").unwrap();

        assert_eq!(snippet, "cors nginx one");
    }

    #[test]
    fn a_spread_match_is_in_the_prompt_when_its_first_word_is() {
        let lines = "A cors\nU nginx";

        assert_eq!(
            search("nginx cors", lines).unwrap(),
            (rank(MatchTier::Spread, false, true), "nginx".to_owned())
        );
        assert_eq!(
            search("cors nginx", lines).unwrap(),
            (rank(MatchTier::Spread, false, false), "cors".to_owned())
        );
    }

    #[test]
    fn a_spread_snippet_prefers_the_first_prompt_with_the_first_word() {
        let (found, snippet) = search(
            "cors nginx",
            "A cors one\nU cors two\nU cors three\nA nginx",
        )
        .unwrap();

        assert_eq!(found, rank(MatchTier::Spread, false, true));
        assert_eq!(snippet, "cors two");
    }

    #[test]
    fn a_spread_match_takes_exact_matches_of_the_first_word_over_typos() {
        let (found, snippet) = search("cors nginx", "U cosr thing\nA cors\nA nginx").unwrap();

        assert_eq!(found, rank(MatchTier::Spread, false, false));
        assert_eq!(snippet, "cors");
    }

    #[test]
    fn a_spread_match_falls_back_to_typos_of_the_first_word() {
        let (found, snippet) = search("cors nginx", "A cosr one\nU cosr two\nA nginx").unwrap();

        assert_eq!(found, rank(MatchTier::Spread, true, true));
        assert_eq!(snippet, "cosr two");

        let (found, snippet) = search("cors nginx", "A cosr one\nA nginx").unwrap();

        assert_eq!(found, rank(MatchTier::Spread, true, false));
        assert_eq!(snippet, "cosr one");
    }

    #[test]
    fn a_spread_match_has_typos_only_when_some_word_has_no_exact_match() {
        let (found, _) = search("cors nginx", "A cosr\nA cors\nA nginz\nA nginx").unwrap();
        assert_eq!(found, rank(MatchTier::Spread, false, false));

        let (found, _) = search("cors nginx", "A cors\nA nginz").unwrap();
        assert_eq!(found, rank(MatchTier::Spread, true, false));
    }

    #[test]
    fn snippets_cut_on_char_boundaries() {
        let line = format!("A {} ziel {}", "ä".repeat(100), "ä".repeat(100));
        let (_, snippet) = search("ziel", &line).unwrap();

        assert!(snippet.contains("ziel"));
        assert!(snippet.starts_with('…') || snippet.ends_with('…'));
        assert!(snippet.chars().count() <= SNIPPET_CHARS + 2);
    }

    #[test]
    fn a_snippet_starts_some_way_before_the_match() {
        let line = format!("A {} ziel {}", "a".repeat(99), "b".repeat(100));
        let (_, snippet) = search("ziel", &line).unwrap();

        assert_eq!(
            snippet,
            format!(
                "…{} ziel {}…",
                "a".repeat(29),
                "b".repeat(SNIPPET_CHARS - 35)
            )
        );
    }

    #[test]
    fn a_snippet_at_the_start_of_a_line_cuts_only_its_end() {
        let line = format!("A ziel {}", "b".repeat(100));
        let (_, snippet) = search("ziel", &line).unwrap();

        assert_eq!(snippet, format!("ziel {}…", "b".repeat(SNIPPET_CHARS - 5)));
    }

    #[test]
    fn a_snippet_at_the_end_of_a_line_fills_its_window_backwards() {
        let line = format!("A {} ziel", "a".repeat(100));
        let (_, snippet) = search("ziel", &line).unwrap();

        assert_eq!(snippet, format!("…{} ziel", "a".repeat(SNIPPET_CHARS - 5)));
    }

    #[test]
    fn a_line_of_exactly_the_snippet_length_is_not_cut() {
        let text = format!("ziel {}", "b".repeat(SNIPPET_CHARS - 5));
        let (_, snippet) = search("ziel", &format!("A {text}")).unwrap();
        assert_eq!(snippet, text);

        let text = format!("{} ziel", "a".repeat(SNIPPET_CHARS - 4));
        let (_, snippet) = search("ziel", &format!("A {text}")).unwrap();
        assert_eq!(snippet, format!("…{}", &text[1..]));
    }

    #[test]
    fn a_snippet_starts_before_the_earliest_matched_word() {
        let line = format!(
            "A {} cors {} nginx {}",
            "a".repeat(39),
            "b".repeat(40),
            "c".repeat(60)
        );
        let (_, snippet) = search("nginx cors", &line).unwrap();

        assert!(snippet.starts_with(&format!("…{} cors", "a".repeat(29))));
    }

    #[test]
    fn a_snippet_counts_escapes_as_the_letters_they_stand_for() {
        let line = format!("A {}ziel{}", "\\n".repeat(40), "b".repeat(100));
        let (_, snippet) = search("ziel", &line).unwrap();

        assert!(snippet.starts_with(&format!("…{}ziel", " ".repeat(30))));
    }

    #[test]
    fn a_snippet_shows_newlines_as_spaces() {
        let (_, snippet) = search("second", "U first\\nsecond").unwrap();

        assert_eq!(snippet, "first second");
    }

    #[test]
    fn an_escaped_backslash_separates_words() {
        assert!(found("path", "A c:\\\\path"));
        assert!(!found("nx", "A c:\\\\path\\nx"));
        assert!(found("x", "A c:\\\\path\\nx"));
    }
}

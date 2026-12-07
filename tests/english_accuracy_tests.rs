//! English-accuracy rules at word commit.
//!
//! Five rules sit on top of the dictionary / restore-raw machinery, all gated
//! by `set_english_override`:
//!
//! 1. ambiguous words — a common English word whose Vietnamese render is
//!    rarely used ("test" → "tét", "or" → "ỏ") is English; the previous
//!    committed word decides the borderline ones;
//! 2. retroactive fix — an English word restores the ambiguous words in front
//!    of it ("this is a test" must not stay "thí í a tét");
//! 3. doubled Telex tone keys — "dismiss"/"lossless" are English words, not
//!    the cancel sequence ("masster" → "master" still cancels);
//! 4. ALL-CAPS acronyms — "JIRA"/"AX"/"DESC" whose render is a rare syllable
//!    keep their letters ("VIEETJ" → "VIỆT" stays Vietnamese);
//! 5. code identifiers — a word glued to a code char ("feed_diff", "a.b") or
//!    ended by one ("raw_chars") shows its literal keystrokes.
//!
//! The host model mirrors the real dispatcher: `feed_diff` per character,
//! `commit_with_boundary_diff(boundary)` on a word break, the boundary char
//! posted natively and reported through `note_separator(boundary)`.

use uvie::diff::Diffable;
use uvie::{InputMethod, UltraFastViEngine};

/// Punctuation that ends a word (the host's break table).
fn is_break(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\t'
            | '\n'
            | '\r'
            | '.'
            | ','
            | ';'
            | ':'
            | '?'
            | '!'
            | '\''
            | '"'
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '<'
            | '>'
            | '/'
            | '\\'
            | '|'
            | '-'
            | '_'
            | '='
            | '+'
            | '*'
            | '&'
            | '^'
            | '%'
            | '$'
            | '#'
            | '@'
            | '~'
            | '`'
    )
}

/// Minimal host: the on-screen text, the caret and the separator bookkeeping.
struct Host {
    engine: UltraFastViEngine,
    text: String,
    caret: usize,
}

impl Host {
    fn new() -> Self {
        Self {
            engine: UltraFastViEngine::new(),
            text: String::new(),
            caret: 0,
        }
    }

    /// Apply a (backspaces, suffix) instruction at the caret.
    fn apply(&mut self, bs: usize, out: &str) {
        let kept = self.caret.saturating_sub(bs);
        let head: String = self.text.chars().take(kept).collect();
        let tail: String = self.text.chars().skip(self.caret).collect();
        self.text = format!("{head}{out}{tail}");
        self.caret = kept + out.chars().count();
    }

    fn feed(&mut self, ch: char) {
        let (bs, out) = self.engine.feed_diff(ch);
        let out = out.to_string();
        self.apply(bs, &out);
    }

    /// Commit the composing word at `boundary`, then post the char natively.
    fn word_break(&mut self, boundary: char) {
        let (bs, out) = self.engine.commit_with_boundary_diff(boundary);
        let out = out.to_string();
        self.apply(bs, &out);
        let head: String = self.text.chars().take(self.caret).collect();
        let tail: String = self.text.chars().skip(self.caret).collect();
        self.text = format!("{head}{boundary}{tail}");
        self.caret += 1;
        self.engine.note_separator(boundary);
    }

    fn type_seq(&mut self, input: &str) -> String {
        for ch in input.chars() {
            if is_break(ch) {
                self.word_break(ch);
            } else {
                self.feed(ch);
            }
        }
        self.text.clone()
    }
}

fn type_telex(input: &str) -> String {
    let mut host = Host::new();
    host.engine.set_input_method(InputMethod::Telex);
    host.type_seq(input)
}

#[test]
fn ambiguous_words_are_english_in_english_sentences() {
    for (input, expected) in [
        // "test"/"best"/"see" render as real Vietnamese syllables alone.
        ("this is a test ", "this is a test "),
        ("as soon as possible ", "as soon as possible "),
        ("if you want to use it ", "if you want to use it "),
        ("I think it is a test ", "I think it is a test "),
        ("The cost of the host ", "The cost of the host "),
        // A rare Vietnamese reading is English everywhere ("ỏ" is unused).
        ("or ", "or "),
        ("of the file ", "of the file "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn vietnamese_sentences_keep_their_marks() {
    for (input, expected) in [
        ("cacs this sinh ", "các thí sinh "),
        ("nos how ", "nó hơ "),
        ("ddaay how ", "đây hơ "),
        ("than this ", "than thí "),
        ("hocj moon ", "học môn "),
        ("lats nuwax ", "lát nữa "),
        ("owr nhaf ", "ở nhà "),
        // A loanword mixed into a Vietnamese sentence keeps it Vietnamese.
        ("ok rets ", "ok rét "),
        ("file lats ", "file lát "),
        // A lone Vietnamese word is never flipped by the ambiguous rule.
        ("bít ", "bít "),
        ("cháo ", "cháo "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn retroactive_fix_restores_older_english_words() {
    // "this"/"is" render "thí"/"í"; the dictionary word "test" proves the
    // sentence is English, so the earlier words are restored too.
    assert_eq!(type_telex("this is a test "), "this is a test ");
    // The walk stops at the first word that is not English: a Vietnamese
    // word before the English one keeps its marks.
    assert_eq!(type_telex("nos this is a test "), "nó this is a test ");
    // At most 3 older words are rewritten.
    assert_eq!(type_telex("this is a real test "), "this is a real test ");
}

#[test]
fn cancelled_english_words_prove_context() {
    // A tone cancel that leaves an English word proves the sentence is
    // English, so the ambiguous words in front of it are restored.
    for (input, expected) in [
        ("this is a carr ", "this is a car "),
        ("this is hiss ", "this is his "),
        ("this is off ", "this is of "),
        // Real Vietnamese evidence in front of the cancel stays Vietnamese.
        ("cos its carr ", "có ít car "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn doubled_tone_keys_in_english_words() {
    for (input, expected) in [
        // The second key is the Telex cancel; the generated dictionary
        // decides whether the English spelling survives or the cancel wins.
        ("off ", "of "),
        ("diff ", "dif "),
        ("lossless ", "lossless "),
        (
            "a diff of the lossless pass ",
            "a dif of the lossless pass ",
        ),
        // Not English: the double key stays a cancel.
        ("masster ", "master "),
        // Nothing to restore: the render is already literal.
        ("class ", "class "),
        ("process ", "process "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn doubled_key_expected_live_and_commit() {
    // The pinned contract: with override on, the last key already shows the
    // committed word, including the words where the cancel wins.
    for (word, live) in [
        // 3-letter words keep the cancel; the third press types the double.
        ("off", "of"),
        ("offf", "off"),
        ("ass", "as"),
        ("err", "er"),
        ("errr", "err"),
        // A more frequent collapse wins: the cancel stays.
        ("lisst", "list"),
        ("pussh", "push"),
        ("herr", "her"),
        ("carr", "car"),
        ("hiss", "his"),
        ("diff", "dif"),
        ("corr", "cor"),
        ("difff", "diff"),
        ("hoss", "hos"),
        // A doubled key inside a real word keeps both letters.
        ("sorrow", "sorrow"),
        ("dismiss", "dismiss"),
        ("duress", "duress"),
        // Ordinary dictionary words and cancel mechanics.
        ("less", "less"),
        ("dessert", "dessert"),
        ("marry", "marry"),
        ("tariff", "tariff"),
        ("gifxx", "gix"),
        ("bafnf", "banf"),
        ("different", "different"),
        ("issue", "issue"),
        ("moss", "moss"),
        ("lossless", "lossless"),
        ("mass", "mass"),
    ] {
        let mut host = Host::new();
        for ch in word.chars() {
            host.feed(ch);
        }
        assert_eq!(host.text, live, "live render for {word:?}");
        host.word_break(' ');
        assert_eq!(
            host.text,
            format!("{live} "),
            "{word:?} changed when the space committed it"
        );
    }

    // "less" then Backspace is "les", and committing keeps it "les".
    let mut host = Host::new();
    for ch in "less".chars() {
        host.feed(ch);
    }
    let (bs, out) = host.engine.backspace_diff();
    let out = out.to_string();
    host.apply(bs, &out);
    assert_eq!(host.text, "les");
    host.word_break(' ');
    assert_eq!(host.text, "les ");
}

#[test]
fn all_caps_acronyms_are_not_sentence_context() {
    // An acronym or a code identifier says nothing about the sentence
    // language: Vietnamese prose is full of them ("dùng cả CI/CD"), so they
    // must not restore the Vietnamese words in front of them.
    for (input, expected) in [
        ("car CI/CD ", "cả CI/CD "),
        ("nos CI/CD ", "nó CI/CD "),
        ("car CI ", "cả CI "),
        ("car CD ", "cả CD "),
        ("car JIRA ", "cả JIRA "),
        ("taats car CI/CD ", "tất cả CI/CD "),
        ("dungf API ", "dùng API "),
        ("nos goij API ", "nó gọi API "),
        // An older acronym is neutral context for the next word.
        ("API cos ", "API có "),
        ("CI car ", "CI cả "),
        // A real English word still restores what is in front of it, but
        // never a top Vietnamese syllable ("cả").
        ("car the ", "cả the "),
        ("this is a test ", "this is a test "),
        ("Hello how are you ", "Hello how are you "),
        // The acronym keeps its letters, the code identifier its keys.
        ("deploy CI/CD ", "deploy CI/CD "),
        ("CI/CD ", "CI/CD "),
        ("JIRA ", "JIRA "),
        ("AX ", "AX "),
        ("VIEETJ NAM ", "VIỆT NAM "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn cancelled_tone_key_commits_the_render() {
    // A double-press cancel is an explicit user choice: the word commits as
    // the cancelled render and the cancelling key is never typed back.
    for (input, expected) in [
        ("carr ", "car "),
        ("carr/", "car/"),
        ("carr the ", "car the "),
        ("carr CI/CD ", "car CI/CD "),
        // A doubled-key word follows the generated dictionary: "off"/"hiss"/
        // "diff" leave the cancel, while "lossless"/"carry" keep their keys.
        ("off ", "of "),
        ("diff ", "dif "),
        ("lossless ", "lossless "),
        ("carry ", "carry "),
        ("err ", "er "),
        // A dictionary prefix wins the key that completes it, so "tesst"
        // stays literal instead of collapsing to "test".
        ("tesst ", "tesst "),
        ("masster ", "master "),
        ("resset ", "reset "),
        ("toffo ", "tofo "),
        // No cancel: the Vietnamese marks stay.
        ("befe ", "bề "),
        ("vieejt ", "việt "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn all_caps_acronyms_keep_their_letters() {
    for (input, expected) in [
        ("JIRA ", "JIRA "),
        ("AX ", "AX "),
        ("OS ", "OS "),
        ("DIR ", "DIR "),
        ("DESC ", "DESC "),
        // A common syllable keeps the acronym Vietnamese.
        ("VIEETJ NAM ", "VIỆT NAM "),
        // Not all caps: the ambiguous / dictionary rules decide those.
        ("the best ", "the best "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn code_identifiers_show_their_literal_keys() {
    for (input, expected) in [
        ("`feed_diff` ", "`feed_diff` "),
        ("`raw_chars` ", "`raw_chars` "),
        ("UVIE_RS_DIR ", "UVIE_RS_DIR "),
        ("try_apply_w_non_cancel ", "try_apply_w_non_cancel "),
        ("uvie_engine_commit_with ", "uvie_engine_commit_with "),
        ("a.b ", "a.b "),
        ("x=1 ", "x=1 "),
        // Glued to text on its left; a leading `@` has no left neighbour.
        ("hoas,@hoas ", "hóa,@hoas "),
        ("uvie-host ", "uvie-host "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn vietnamese_punctuation_is_not_code() {
    for (input, expected) in [
        // `(`, `/`, `-`, `:`, `,` and a terminating `.` are normal prose.
        ("tieengs, ", "tiếng, "),
        ("(tieengs) ", "(tiếng) "),
        ("tieengs/vieetj ", "tiếng/việt "),
        ("tieengs-vieetj ", "tiếng-việt "),
        ("tieengs: ", "tiếng: "),
        ("tieengs. ", "tiếng. "),
        ("nguowif ", "người "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn top_vietnamese_words_survive_the_english_rules() {
    // The rarity score comes from a word list, not a corpus, so the most
    // common particles score as rare ("nó" 1, "vẻ" 7, "bú" 0). A render on
    // the curated top-syllable list is a word Vietnamese speakers type: the
    // English rules keep it unless the sentence really is English.
    for (input, expected) in [
        // The interjection "ưm" ("wm") is Vietnamese, not the English "wm".
        ("wm ", "ưm "),
        ("Wm ", "Ưm "),
        ("wm ddungs roofi ", "ưm đúng rồi "),
        ("the wm ", "the wm "),
        // A short particle as the previous word ("em", "to") is neutral, not
        // English, so the next word keeps its marks.
        ("em nos ", "em nó "),
        ("em nos laf ver ", "em nó là vẻ "),
        ("to nos ", "to nó "),
        // A longer one ("anh") keeps the sentence Vietnamese.
        ("anh nos ", "anh nó "),
        // A score-0 reading ("bú") no longer flips everywhere.
        ("bus ", "bú "),
        ("em bus ", "em bú "),
        // A top syllable is never restored by a later English word.
        ("ver the ", "vẻ the "),
        ("nos the ", "nó the "),
        ("cos ver ok ", "có vẻ ok "),
        // An acronym is no sentence-language signal ("cả CI/CD").
        ("car CI/CD ", "cả CI/CD "),
        // An English sentence still restores them.
        ("the car ", "the car "),
        ("the bus ", "the bus "),
        ("my car is red ", "my car is red "),
        ("I love this car ", "I love this car "),
        ("it is the best car ", "it is the best car "),
        // Nothing changes for the other English rules.
        ("this is a test ", "this is a test "),
        ("Hello how are you ", "Hello how are you "),
        (
            "a diff of the lossless pass ",
            "a dif of the lossless pass ",
        ),
        ("what is best ", "what is best "),
    ] {
        assert_eq!(type_telex(input), expected, "input: {input:?}");
    }
}

#[test]
fn toggle_off_keeps_the_vietnamese_render() {
    let mut host = Host::new();
    host.engine.set_english_override(false);
    assert_eq!(host.type_seq("this is a test "), "thí í a tét ");
    let mut host = Host::new();
    host.engine.set_english_override(false);
    assert_eq!(host.type_seq("off "), "of ");
}

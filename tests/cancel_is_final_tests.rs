//! A double-press tone cancel is final: what the user SAW is what the word
//! commits as.
//!
//! The reported bug: "usser" shows "user" while typing (the second `s`
//! cancels the sắc) but Space turned it back into "usser"; same for "err" →
//! "er" → "err" and "massk" → "massk". Root cause: the commit-time English
//! rules (dictionary, doubled-key word list, suffixed doubled-key stems,
//! restore-raw) read the RAW keystrokes, which still hold the cancelled key,
//! so the boundary re-inserted a key the screen had already dropped.
//!
//! These tests lock the invariant for the whole class instead of a list of
//! words: for every alphabetic word typed through the diff API, if a doubled
//! tone key appears in the keystrokes and the screen shows a plain-letter
//! word that differs from them (a cancel collapsed it), pressing Space must
//! append the space and change nothing else.

use uvie::diff::Diffable;
use uvie::{InputMethod, UltraFastViEngine};

fn apply(screen: &mut Vec<char>, bs: usize, suffix: &str) {
    let n = screen.len().saturating_sub(bs);
    screen.truncate(n);
    screen.extend(suffix.chars());
}

/// Type `word` (no separator) and return the screen, then the screen after a
/// Space.
fn type_then_space(method: InputMethod, word: &str) -> (String, String) {
    let mut e = UltraFastViEngine::new();
    e.set_input_method(method);
    let mut screen = Vec::new();
    for ch in word.chars() {
        let (bs, s) = e.feed_diff(ch);
        let s = s.to_string();
        apply(&mut screen, bs, &s);
    }
    let before: String = screen.iter().collect();
    let (bs, s) = e.feed_diff(' ');
    let s = s.to_string();
    apply(&mut screen, bs, &s);
    (before, screen.iter().collect())
}

fn has_doubled_tone_key(word: &str, tone_keys: &str) -> bool {
    let b: Vec<char> = word.chars().map(|c| c.to_ascii_lowercase()).collect();
    b.windows(2)
        .any(|w| w[0] == w[1] && tone_keys.contains(w[0]))
}

/// `screen` is `word` with exactly one key of a doubled tone-key pair
/// removed - the visible result of a double-press cancel.
fn is_cancel_collapse(word: &str, screen: &str, tone_keys: &str) -> bool {
    let w: Vec<char> = word.chars().collect();
    (1..w.len()).any(|i| {
        w[i].eq_ignore_ascii_case(&w[i - 1])
            && tone_keys.contains(w[i].to_ascii_lowercase())
            && w[..i]
                .iter()
                .chain(&w[i + 1..])
                .copied()
                .collect::<String>()
                == screen
    })
}

/// The invariant, checked on one word. Returns a failure description.
fn check(method: InputMethod, tone_keys: &str, word: &str) -> Option<String> {
    if !word.chars().all(|c| c.is_ascii_alphanumeric()) || !has_doubled_tone_key(word, tone_keys) {
        return None;
    }
    let (before, after) = type_then_space(method, word);
    // Only words the cancel visibly collapsed into plain letters: the screen
    // is the keystrokes with one key of a doubled tone-key pair dropped.
    let collapsed = is_cancel_collapse(word, &before, tone_keys);
    if !collapsed {
        return None;
    }
    let want = format!("{before} ");
    (after != want).then(|| format!("{word:?}: screen {before:?} became {after:?} on Space"))
}

fn assert_no_failures(failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "{} words rewrote a cancelled render on Space:\n{}",
        failures.len(),
        failures
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn reported_words() {
    for (input, expected) in [
        ("usser ", "user "),
        ("Usser ", "User "),
        ("USSER ", "USER "),
        ("err ", "er "),
        ("massk ", "mask "),
        ("Massk ", "Mask "),
        ("MASSK ", "MASK "),
        // The same words mid-sentence, and with every boundary key.
        ("the usser is ", "the user is "),
        ("usser.", "user."),
        ("usser,", "user,"),
        ("err\n", "er\n"),
        ("asstra. asstra,\n", "astra. astra,\n"),
        ("asstra the ", "astra the "),
        ("assst ", "asst "),
        ("self.asstra ", "self.asstra "),
        ("self.possition ", "self.possition "),
        ("https://x/carreer ", "https://x/carreer "),
    ] {
        let mut e = UltraFastViEngine::new();
        e.set_input_method(InputMethod::Telex);
        let mut screen = Vec::new();
        for ch in input.chars() {
            let (bs, s) = e.feed_diff(ch);
            let s = s.to_string();
            apply(&mut screen, bs, &s);
        }
        let got: String = screen.iter().collect();
        assert_eq!(got, expected, "input {input:?}");
    }
}

#[test]
fn a_dictionary_hit_after_a_cancel_does_not_pin_the_double() {
    for method in [InputMethod::Telex, InputMethod::SimpleTelex] {
        for (input, expected) in [
            ("asstra", "astra"),
            ("Asstra", "Astra"),
            ("ASSTRA", "ASTRA"),
            ("asstrology", "astrology"),
            ("assterisk", "asterisk"),
            ("possition", "position"),
            ("carreer", "career"),
            ("carreless", "careless"),
            ("caffeteria", "cafeteria"),
            ("affdelay", "afdelay"),
            ("exxtra", "extra"),
            ("ajjtra", "ajtra"),
            ("assstra", "asstra"),
        ] {
            let (before, after) = type_then_space(method, input);
            assert_eq!(before, expected, "typing {input:?}");
            assert_eq!(after, format!("{expected} "), "committing {input:?}");
        }
    }
}

#[test]
fn cancel_survives_editing_a_dictionary_prefix() {
    let mut e = UltraFastViEngine::new();
    let mut screen = Vec::new();
    for (ch, expected) in "asst<tra<o".chars().zip([
        "a", "á", "as", "ast", "as", "ast", "astr", "astra", "astr", "astro",
    ]) {
        let (bs, suffix) = if ch == '<' {
            e.backspace_diff()
        } else {
            e.feed_diff(ch)
        };
        assert!(bs <= screen.len());
        apply(&mut screen, bs, suffix);
        assert_eq!(screen.iter().collect::<String>(), expected, "key {ch:?}");
        assert_eq!(&*e.current_output_diff(), expected);
    }
    assert_eq!(&*e.word_raw_string(), "asstro");
    assert_eq!(e.commit_with_boundary_diff('.'), (0, ""));
}

#[test]
fn a_third_press_types_the_literal_double() {
    for (input, expected) in [
        ("offf", "off"),
        ("errr", "err"),
        ("difff", "diff"),
        ("masss", "mass"),
        ("ussser", "usser"),
    ] {
        let (before, after) = type_then_space(InputMethod::Telex, input);
        assert_eq!(before, expected, "input {input:?}");
        assert_eq!(after, format!("{expected} "), "input {input:?}");
    }
}

#[test]
fn dictionary_words_show_their_double_while_typing() {
    // The doubled spelling is on screen BEFORE Space, so Space changes
    // nothing either way.
    for word in [
        "mass", "boss", "pass", "class", "chess", "sorrow", "toss", "business", "coffee",
        "darkness", "lossless", "massive", "process", "address",
    ] {
        let (before, after) = type_then_space(InputMethod::Telex, word);
        if word.len() >= 5 || before == word {
            assert_eq!(after, format!("{before} "), "{word:?} rewrote on Space");
        }
    }
    for word in [
        "mass",
        "boss",
        "chess",
        "sorrow",
        "business",
        "darkness",
        "lossless",
        "assist",
        "assistant",
        "assume",
        "coffee",
        "coffees",
        "office",
        "carry",
        "arrive",
        "dessert",
        "passive",
        "massive",
        "class",
        "exxon",
        "diffing",
        "USSR",
        "uses",
        "asks",
        "coffee2",
        "assistance123",
        "coffeeshop",
        "coffeescript",
        "errorhandler",
        "arraymap",
        "assistedliving",
        "officetools",
    ] {
        let (before, after) = type_then_space(InputMethod::Telex, word);
        assert_eq!(after, format!("{word} "));
        assert_eq!(
            before, word,
            "{word:?} must show its literal keys while typing"
        );
    }
}

#[test]
fn english_corpus_never_rewrites_a_cancel_on_space() {
    let corpus = include_str!("data/english_100k.txt");
    let failures: Vec<String> = corpus
        .lines()
        .take(40_000)
        .filter_map(|w| check(InputMethod::Telex, "sfrxj", w.trim()))
        .collect();
    assert_no_failures(failures);
}

#[test]
fn vietnamese_syllables_with_a_cancel_never_rewrite_on_space() {
    // Every syllable of the word list, typed with a doubled tone key after
    // it (the user cancels the tone) and then a consonant/vowel tail - the
    // shapes "usser", "massk" and "err" come from.
    let corpus = include_str!("data/vietnamese_22k.txt");
    let mut failures = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in corpus.lines() {
        for syl in line.split_whitespace() {
            if !syl.chars().all(|c| c.is_ascii_alphabetic()) || !seen.insert(syl.to_string()) {
                continue;
            }
            for key in ["s", "f", "r", "x", "j"] {
                for tail in ["", "k", "t", "er", "e", "a", "ing"] {
                    let word = format!("{syl}{key}{key}{tail}");
                    failures.extend(check(InputMethod::Telex, "sfrxj", &word));
                }
            }
        }
    }
    assert_no_failures(failures);
}

#[test]
fn random_keystrokes_never_rewrite_a_cancel_on_space() {
    // Deterministic xorshift so a failure is reproducible.
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let letters: Vec<char> = "abcdeghiklmnopqrstuvwxy".chars().collect();
    let tones: Vec<char> = "sfrxj".chars().collect();
    let mut failures = Vec::new();
    for _ in 0..30_000 {
        let len = 1 + (next() % 4) as usize;
        let mut word = String::new();
        for _ in 0..len {
            word.push(letters[(next() % letters.len() as u64) as usize]);
        }
        let t = tones[(next() % tones.len() as u64) as usize];
        word.push(t);
        word.push(t);
        let tail = (next() % 4) as usize;
        for _ in 0..tail {
            word.push(letters[(next() % letters.len() as u64) as usize]);
        }
        failures.extend(check(InputMethod::Telex, "sfrxj", &word));
    }
    assert_no_failures(failures);
}

#[test]
fn vni_double_digit_cancel_never_rewrites_on_space() {
    let mut failures = Vec::new();
    for base in ["a", "ra", "ca", "to", "use", "ma", "viet", "hoa"] {
        for d in ["1", "2", "3", "4", "5"] {
            for tail in ["", "k", "n", "er", "a"] {
                let word = format!("{base}{d}{d}{tail}");
                let (before, after) = type_then_space(InputMethod::Vni, &word);
                if is_cancel_collapse(&word, &before, "12345") && after != format!("{before} ") {
                    failures.push(format!("{word:?}: {before:?} -> {after:?}"));
                }
            }
        }
    }
    assert_no_failures(failures);
}

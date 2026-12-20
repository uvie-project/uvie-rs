//! Offline comparison, never used by the input pipeline.
//! cargo run --release --example audit_language -- [extra-word-list] > words.tsv
//! The extra list is scored only on lowercase words outside the built-in corpus.
use std::collections::BTreeSet;
use std::io::{self, Write};
use uvie::UltraFastViEngine;
use uvie::diff::Diffable;
use uvie::tables::is_legal_syllable;
use uvie::tone::{is_vowel_unicode, map_vowel_with_tone};

// Is there a legal onset, vowel cluster and final consonant for this render?
// Try all splits so that glides in "gi" and "qu" can belong to the onset.
fn plausible_syllable(render: &str) -> bool {
    let mut tone = 0;
    let letters: Vec<char> = render
        .chars()
        .map(|c| {
            if c == 'đ' {
                return 'd';
            }
            let base = map_vowel_with_tone(c, 0);
            if base != c {
                tone = (1..=5)
                    .find(|&t| map_vowel_with_tone(base, t) == c)
                    .unwrap();
            }
            base
        })
        .collect();
    for start in 0..letters.len().min(4) {
        let (head, rest) = letters.split_at(start);
        let n = rest.iter().take_while(|&&c| is_vowel_unicode(c)).count();
        let (vowels, tail) = rest.split_at(n);
        if n == 0 || !head.iter().chain(tail).all(char::is_ascii) {
            continue;
        }
        if is_legal_syllable(
            head.iter().collect::<String>().as_bytes(),
            vowels,
            tail.iter().collect::<String>().as_bytes(),
            tone,
            false,
        ) {
            return true;
        }
    }
    false
}

fn render(keys: &str, overrides: bool) -> String {
    let mut engine = UltraFastViEngine::new();
    engine.set_english_override(overrides);
    let mut text = String::new();
    // With overrides off, stop before the separator: even the bookkeeping
    // that records language evidence for a *later* word must not run.
    for key in keys.chars().chain(overrides.then_some(' ')) {
        let (bs, suffix) = engine.feed_diff(key);
        for _ in 0..bs {
            text.pop().expect("edit outside the word");
        }
        text.push_str(suffix);
    }
    if overrides {
        assert_eq!(text.pop(), Some(' '));
    }
    text
}

#[derive(Default)]
struct Scores {
    total: usize,
    correct: [usize; 5],
}

impl Scores {
    fn score(&mut self, out: &mut impl Write, group: &str, keys: &str, target: &str) {
        let current = render(keys, true);
        let plain = render(keys, false);
        let grammar = if plausible_syllable(&plain) {
            &plain
        } else {
            keys
        };
        // A plain-letter difference can be an intentional Telex cancellation.
        let guarded = if plain.is_ascii() { &plain } else { grammar };
        // Optional veto only for longer marked tokens left alone by the
        // current engine. This is a prediction, not a second edit in the IME.
        let hybrid = if keys.len() >= 5 && current == plain {
            guarded
        } else {
            &current
        };
        self.total += 1;
        write!(out, "{group}\t{keys}\t{target}").unwrap();
        for (count, result) in self
            .correct
            .iter_mut()
            .zip([&current, &plain, grammar, guarded, hybrid])
        {
            *count += usize::from(result == target);
            write!(out, "\t{result}").unwrap();
        }
        writeln!(out).unwrap();
    }

    fn report(&self, group: &str) {
        eprintln!(
            "{group}: {} cases, correct [engine, off, grammar, guarded, hybrid] = {:?}",
            self.total, self.correct
        );
    }
}

fn words(data: &str) -> BTreeSet<&str> {
    data.lines()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase()))
        .collect()
}

fn main() -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    writeln!(
        out,
        "group\tkeys\ttarget\tengine\toff\tgrammar\tguarded\thybrid"
    )?;
    let english = words(include_str!("../tests/data/english_100k.txt"));
    let mut vi = Scores::default();
    let mut conflicts = 0;
    for line in include_str!("../tests/data/vietnamese_telex_pairs.txt").lines() {
        let (keys, target) = line.split_once('\t').unwrap();
        conflicts += usize::from(english.contains(keys) && keys != target);
        vi.score(&mut out, "vi", keys, target);
    }
    eprintln!("Same keys, different targets: {conflicts}");
    vi.report("vi");

    let mut en = Scores::default();
    let mut cancel = Scores::default();
    for &word in &english {
        en.score(&mut out, "en", word, word);
        // Exercise deliberate double taps separately from literal English.
        for (i, c) in word.char_indices() {
            if i == 0
                || !matches!(c, 's' | 'f' | 'r' | 'x' | 'j')
                || word[..i].ends_with(c)
                || word[i + 1..].starts_with(c)
            {
                continue;
            }
            let mut keys = word.to_owned();
            keys.insert(i, c);
            if render(&keys[..i + 2], false) == word[..i + 1] && render(&keys, false) == word {
                cancel.score(&mut out, "cancel", &keys, word);
            }
        }
    }
    en.report("en");
    cancel.report("cancel");
    if let Some(path) = std::env::args_os().nth(1) {
        let mut extra = Scores::default();
        let data = std::fs::read_to_string(path)?;
        for word in words(&data).difference(&english) {
            extra.score(&mut out, "extra", word, word);
        }
        extra.report("extra");
    }
    out.flush()
}

//! Static helper methods used by the diff pipeline: diff computation, word
//! boundary detection, V-C-V split point, and re-rendering.

use crate::buffers::{CharVec, OutBuffer};
use crate::diff::{Diffable, MIN_DOUBLED_WORD_LEN};
use crate::engine::UltraFastViEngine;
use crate::modes::{IS_TONE_KEY, InputMethod, Mode};
use crate::validation::SyllableValidator;

impl UltraFastViEngine {
    /// Compute minimal diff from `prev` → `new`, writing suffix into `out`.
    ///
    /// Returns `(backspaces, suffix_len)`. The caller sends `backspaces`
    /// delete keys then types the `suffix` chars to transform `prev` → `new`.
    pub(crate) fn diff_into(prev: &str, new: &str, out: &mut OutBuffer) -> (usize, usize) {
        // Single-pass: count common prefix and track prev char count
        // simultaneously, avoiding the double `.chars().count()` iteration.
        let mut common = 0usize;
        let mut prev_count = 0usize;
        let mut prev_iter = prev.chars();
        let mut new_iter = new.chars();
        loop {
            let p = prev_iter.next();
            if p.is_some() {
                prev_count += 1;
            }
            match (p, new_iter.next()) {
                (Some(a), Some(b)) if a == b => common += 1,
                _ => break,
            }
        }
        // Count remaining prev chars (after the common prefix)
        for _ in prev_iter {
            prev_count += 1;
        }
        let backspaces = prev_count - common;
        out.clear();
        for c in new.chars().skip(common) {
            let _ = out.push(c);
        }
        (backspaces, out.len())
    }

    /// Returns true for characters that end the current composing word.
    ///
    /// Any ASCII non-alphanumeric character is a word boundary — this covers
    /// `/`, `\`, `-`, `_`, `@`, `#`, etc. that users type mid-sentence
    /// (e.g. URLs, paths, code). Without this, a leading `/` would be pushed
    /// into the buffer as a literal consonant, corrupting `is_legal_onset`
    /// and silently disabling tone/modifier application for the rest of the
    /// word (see bug #11: `/duowcs` produced `/duowcs` instead of `/được`).
    ///
    /// Digits are NOT boundaries because VNI uses `0-9` as tone/modifier keys.
    /// Non-ASCII characters (incl. precomposed Vietnamese) are NOT boundaries
    /// here — they are decomposed by `feed()` and flow through the normal path.
    /// Unicode whitespace is still a boundary via `is_whitespace()`.
    #[inline]
    pub(crate) fn is_word_boundary(ch: char) -> bool {
        ch.is_whitespace() || (ch.is_ascii() && !ch.is_ascii_alphanumeric())
    }

    /// Returns true if the composed output equals the raw input (no Vietnamese transforms).
    ///
    /// `render_passthrough` preserves `đ`/`Đ` for a `dd` pair while emitting
    /// the remaining raw keys literally, so a `dd`/`DD` pair in `raw` must be
    /// allowed to match a single `đ`/`Đ` in `composed`. Without this every
    /// `dd`-initial invalid word compared unequal ('d' vs 'đ'), `is_now_raw`
    /// stayed false, and the optimistic-consonant / V-C-V paths never ran for
    /// words like "ddeefbo" (which should render "đềbo" like "neefbo" → "nềbo").
    #[inline]
    pub(crate) fn is_raw_passthrough_slice(raw: &[char], composed: &str) -> bool {
        if raw.is_empty() {
            return true;
        }
        let mut ci = composed.chars();
        let mut i = 0;
        while i < raw.len() {
            if i + 1 < raw.len()
                && raw[i].eq_ignore_ascii_case(&'d')
                && raw[i + 1].eq_ignore_ascii_case(&'d')
            {
                match ci.next() {
                    Some('đ') | Some('Đ') => {
                        i += 2;
                        continue;
                    }
                    _ => return false,
                }
            }
            match ci.next() {
                Some(c) if c == raw[i] => {}
                _ => return false,
            }
            i += 1;
        }
        ci.next().is_none()
    }

    /// Find the V-C-V split point: index in raw_chars where the second syllable starts.
    pub(crate) fn find_split_point(&self, raw: &[char]) -> usize {
        let n = raw.len();
        if n == 0 {
            return 0;
        }
        let new_vowel_pos = n - 1;
        let mut last_old_vowel = 0usize;
        let mut found_old_vowel = false;
        for i in (0..new_vowel_pos).rev() {
            if Self::is_ascii_vowel(raw[i] as u8) {
                last_old_vowel = i;
                found_old_vowel = true;
                break;
            }
        }
        if !found_old_vowel {
            return 0;
        }
        if last_old_vowel >= new_vowel_pos {
            return 0;
        }
        let run_start = (last_old_vowel + 1..new_vowel_pos)
            .find(|&i| !Self::is_ascii_vowel(raw[i] as u8))
            .unwrap_or(new_vowel_pos);
        let run = &raw[run_start..new_vowel_pos];

        // The consonant run may contain keys that were consumed as
        // tone/modifier marks on the first syllable ("neefbo": 'f' is
        // huyền on "nề", not an onset). The syllable boundary is the
        // longest suffix of the run that is a legal Vietnamese onset —
        // digraphs like "tr"/"ng" stay together, a stray tone key is
        // left in syllable 1.
        //
        // When NO suffix is a legal onset, syllable 2 cannot start with a
        // consonant at all: the whole run stays in syllable 1 (as coda and
        // consumed tone keys) and syllable 2 is the bare new vowel —
        // "vieetju" splits "việt" + "u", not "viê" + "tju".
        let mut split = new_vowel_pos;
        if run.len() == 1 {
            split = run_start;
        } else if run.len() > 1 {
            for take in (1..=run.len()).rev() {
                let tail = &run[run.len() - take..];
                let mut onset_raw = [0u8; 4];
                let mut k = 0usize;
                for &c in tail.iter().take(4) {
                    onset_raw[k] = c as u8;
                    k += 1;
                }
                if crate::tables::is_legal_onset(&onset_raw[..k]) {
                    split = new_vowel_pos - take;
                    break;
                }
            }
        }

        // When syllable 1 carries a tone mark, the consonant run may contain
        // keys that were already consumed as its coda/tone — stealing them
        // as syllable 2's onset corrupts a finished toned syllable:
        //
        // - A tone key doubles as a legal onset: in "tieengsu" the 's' is
        //   both sắc on "tiếng" and a possible "su" onset.
        // - A coda consonant looks like an onset: in "dduowjcu" the 'c' is
        //   the coda of "được", not the onset of "cu".
        //
        // Toneless syllables keep the plain onset migration ("neebo" →
        // "nê"+"bo", "toocaa" → "tô"+"câ"): there the consonant was a
        // literal coda and re-interpreting it as an onset is the feature.
        // For a toned syllable, the onset migration is only legitimate when
        // syllable 1 survives as real Vietnamese AND keeps everything but
        // the migrated coda — "mast" commits "má" + "te" because "mát" minus
        // its coda 't' is exactly "má". When that does not hold, the run
        // contains keys already consumed as coda/tone and stealing them
        // corrupts the finished syllable:
        //
        // - A tone key doubles as a legal onset: in "tieengsu" the 's' is
        //   both sắc on "tiếng" and a possible "su" onset — "tieng" loses
        //   the sắc, so the bare-vowel split "tiếng" + "u" wins.
        // - A coda consonant looks like an onset: in "dduowjcu" the 'c' is
        //   the coda of "được", and "dduowj" re-renders as "đuợ" (the horn
        //   resolution breaks without the coda) — not "đượ".
        //
        // Toneless syllables skip this entirely ("neebo" → "nê"+"bo",
        // "toocaa" → "tô"+"câ"): there the consonant was a literal coda and
        // re-interpreting it as an onset is the feature. Two more guards:
        //
        // - `run.len() > 1`: a run holding a lone tone key ("meexyz": `[x]`,
        //   "seejing": `[j]`) means the onset candidate IS the tone key;
        //   stealing it is the documented prefix-commit behavior.
        // - `syl1_is_raw`: if stealing the consonant leaves syllable 1 as
        //   raw passthrough ("thuongse": "thuong" lacks the `w` for "ươ"),
        //   the word is malformed and degrading to literal is the contract.
        if run.len() > 1 && split < new_vowel_pos && Self::has_tone_mark(&self.diff.last_valid_out)
        {
            let syl1: CharVec<24> = raw[..split].iter().copied().collect();
            let syl1_out = Self::rerender_chars(&syl1, self.mode, self.is_simple_telex);
            let syl1_is_raw = Self::is_raw_passthrough_slice(&syl1[..], &syl1_out);
            if !syl1_is_raw {
                let stripped = Self::strip_trailing_coda(&self.diff.last_valid_out);
                if &*syl1_out != stripped {
                    let syl1_full: CharVec<24> = raw[..new_vowel_pos].iter().copied().collect();
                    let full_out =
                        Self::rerender_chars(&syl1_full, self.mode, self.is_simple_telex);
                    if full_out == self.diff.last_valid_out {
                        split = new_vowel_pos;
                    }
                }
            }
        }

        split
    }

    /// `last_valid_out` minus its trailing coda consonants — the rendered
    /// form syllable 1 should have after a legitimate onset migration.
    /// Coda consonants are ASCII letters; vowel letters (including the
    /// i/u/o glide finals) and every non-ASCII toned vowel stop the strip.
    fn strip_trailing_coda(text: &str) -> &str {
        text.trim_end_matches(|c: char| {
            c.is_ascii_alphabetic()
                && !matches!(
                    c,
                    'a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'A' | 'E' | 'I' | 'O' | 'U' | 'Y'
                )
        })
    }

    /// True when the rendered text carries a Vietnamese tone mark
    /// (sắc/huyền/hỏi/ngã/nặng). The toneless Vietnamese alphabet is ASCII
    /// plus ă/â/đ/ê/ô/ơ/ư (and capitals) — any other non-ASCII letter is a
    /// toned form.
    #[inline]
    fn has_tone_mark(text: &str) -> bool {
        text.chars().any(|c| {
            c.is_alphabetic()
                && !c.is_ascii()
                && !matches!(
                    c,
                    'ă' | 'â'
                        | 'đ'
                        | 'ê'
                        | 'ô'
                        | 'ơ'
                        | 'ư'
                        | 'Ă'
                        | 'Â'
                        | 'Đ'
                        | 'Ê'
                        | 'Ô'
                        | 'Ơ'
                        | 'Ư'
                )
        })
    }

    /// Re-render a slice of chars through the engine and return rendered output.
    ///
    /// On `std`: uses a thread-local scratch engine to avoid allocating a
    /// fresh `UltraFastViEngine` on every V-C-V split.
    /// On `no_std`: creates a new engine each time (no `thread_local!`).
    ///
    /// Sets both `mode` AND `input_method` on the scratch engine so that
    /// `decompose_vietnamese_char` (which uses `input_method`) works correctly
    /// for VNI precomposed input.
    pub(crate) fn rerender_chars(
        raw: &[char],
        mode: &'static Mode,
        is_simple_telex: bool,
    ) -> OutBuffer {
        #[cfg(feature = "std")]
        {
            thread_local! {
                static SCRATCH: std::cell::RefCell<UltraFastViEngine> =
                    std::cell::RefCell::new(UltraFastViEngine::new());
            }
            SCRATCH.with(|s| {
                let mut eng = s.borrow_mut();
                eng.clear();
                eng.mode = mode;
                // Sync input_method with the mode so decompose_vietnamese_char
                // uses the correct Telex/VNI key mappings.
                eng.input_method = match mode.resolver {
                    crate::modes::ResolverKind::Telex => InputMethod::Telex,
                    crate::modes::ResolverKind::Vni => InputMethod::Vni,
                };
                eng.is_simple_telex = is_simple_telex;
                for &c in raw {
                    eng.feed(c);
                }
                eng.out_buf.clone()
            })
        }
        #[cfg(not(feature = "std"))]
        {
            let mut eng = UltraFastViEngine::new();
            eng.mode = mode;
            eng.input_method = match mode.resolver {
                crate::modes::ResolverKind::Telex => InputMethod::Telex,
                crate::modes::ResolverKind::Vni => InputMethod::Vni,
            };
            eng.is_simple_telex = is_simple_telex;
            for &c in raw {
                eng.feed(c);
            }
            eng.out_buf.clone()
        }
    }

    #[inline]
    pub(crate) fn is_ascii_vowel(b: u8) -> bool {
        matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'y')
    }

    #[inline]
    pub(crate) fn is_tone_key_in_mode(ch: char, mode: &Mode) -> bool {
        let b = ch as u8;
        mode.classify[b as usize] & IS_TONE_KEY != 0
    }

    /// True when the word's last two keystrokes are the same tone key
    /// ("mas**s**", "tim**ff**") — the standard Telex/VNI double-key cancel.
    /// The pipeline consumes the second key, so the raw word and the
    /// pipeline's raw diverge and the commit must not be treated as final.
    #[inline]
    pub(crate) fn ends_with_doubled_tone_key(word: &[char], mode: &Mode) -> bool {
        let n = word.len();
        n >= 2
            && word[n - 1].eq_ignore_ascii_case(&word[n - 2])
            && Self::is_tone_key_in_mode(word[n - 1].to_ascii_lowercase(), mode)
    }

    /// True when a doubled tone key sits between the two halves of an `a…a`
    /// circumflex attempt ("ra**ss**a", "ta**xx**a"). The pair is a failed
    /// `aa` → `â`: `â` is an always-closed rhyme, so an open syllable can
    /// never be Vietnamese intent. The cancel collapse is not what the user
    /// meant, so the commit must restore the literal keystrokes.
    ///
    /// `ê` and `ô` (the `e…e` / `o…o` halves) are valid open rhymes, so those
    /// keep the standard collapse ("toffo" → "tofo", "resse" → "rese").
    #[inline]
    pub(crate) fn cancelled_a_circumflex_pair(word: &[char], mode: &Mode) -> bool {
        word.windows(4).any(|w| {
            w[1] == w[2]
                && Self::is_tone_key_in_mode(w[1].to_ascii_lowercase(), mode)
                && w[0].eq_ignore_ascii_case(&'a')
                && w[3].eq_ignore_ascii_case(&'a')
        })
    }

    /// A scratch engine configured exactly like the live one, so a replay
    /// behaves like a fresh typing session. `english_override` selects whether
    /// the dictionary / restore-raw rules are active.
    pub(crate) fn scratch_engine(&self, english_override: bool) -> UltraFastViEngine {
        let mut scratch = UltraFastViEngine::new();
        scratch.set_input_method(self.input_method());
        scratch.set_modern_orthography(self.modern_orthography());
        scratch.set_quick_start(self.quick_start());
        scratch.set_quick_telex(self.quick_telex());
        scratch.set_relaxed_coda(self.relaxed_coda());
        scratch.set_english_override(english_override);
        scratch.set_cross_word_rewrite(self.cross_word_rewrite());
        scratch
    }

    /// A scratch engine that replays keystrokes exactly like the live one
    /// (same input method, orthography and shorthand options), but with the
    /// English dictionary override disabled - so a dictionary word typed into
    /// it renders as the Vietnamese transform instead of committing raw.
    fn scratch_word_engine(&self) -> UltraFastViEngine {
        self.scratch_engine(false)
    }

    /// True when the word re-rendered as pure Vietnamese (no dictionary
    /// override) stays plain letters — no Vietnamese diacritics. An English
    /// word that would come out as "rétlesnes" is never what the user meant,
    /// so the sticky raw passthrough keeps it.
    ///
    /// Runs a scratch replay of the word with the override disabled: only
    /// reached while a cancel fallback is armed, never on the normal path.
    pub(crate) fn word_renders_plain(&self, word_raw: &[char]) -> bool {
        let mut scratch = self.scratch_word_engine();
        for &c in word_raw {
            let _ = scratch.feed_diff(c);
        }
        scratch.current_output_diff().is_ascii()
    }

    pub(crate) fn cancelled_stem(&self) -> Option<usize> {
        if self.input_method == InputMethod::Vni {
            return None;
        }
        if self.diff.word_had_cancel {
            crate::tables::cancel_stem(&self.diff.word_raw)
        } else if self.diff.word_had_modifier_cancel {
            crate::tables::w_compound(&self.diff.word_raw)
        } else {
            None
        }
    }

    /// The only allowed difference is a single missing key inside a complete
    /// stem. Never replace marks, a committed prefix or an edit in the suffix.
    pub(crate) fn repair_cancelled_spelling(&mut self, committed_before: &OutBuffer) -> bool {
        let Some(stem_len) = self.cancelled_stem() else {
            return false;
        };
        let raw = &self.diff.word_raw;
        let prefix = &self.diff.diff_committed;
        let text = &self.diff.prev_rendered;
        if self.diff.word_raw_overflowed
            || committed_before != prefix
            || raw.len() != prefix.len() + text.len() + 1
            || !prefix.is_ascii()
            || !text.is_ascii()
            || !raw.iter().all(char::is_ascii_alphanumeric)
        {
            return false;
        }
        let screen = prefix.chars().chain(text.chars());
        let i = raw
            .iter()
            .copied()
            .zip(screen.clone())
            .take_while(|(a, b)| a == b)
            .count();
        if i < prefix.len() || i >= stem_len || !raw[i + 1..].iter().copied().eq(screen.skip(i)) {
            return false;
        }
        let repeated_tone = Self::ends_with_doubled_tone_key(&raw[..=i], self.mode);
        if !(repeated_tone
            || (self.diff.word_had_modifier_cancel && raw[i].eq_ignore_ascii_case(&'w')))
        {
            return false;
        }
        let text = &mut self.diff.prev_rendered;
        text.clear();
        for &c in &raw[prefix.len()..] {
            let _ = text.push(c);
        }
        true
    }

    /// A short hit one consonant after a cancel ("asst") should not
    /// interrupt a viable prefix ("ast" -> "astra"). Keep genuine doubles
    /// ("mass"), inflections ("offs") and non-adjacent keys ("uses").
    pub(crate) fn keep_short_cancel_prefix(&self) -> bool {
        let raw = &self.diff.word_raw;
        if !self.diff.word_had_cancel || raw.len() >= MIN_DOUBLED_WORD_LEN {
            return false;
        }
        let Some((&last, stem)) = raw.split_last() else {
            return false;
        };
        Self::ends_with_doubled_tone_key(stem, self.mode)
            && !Self::is_ascii_vowel(last.to_ascii_lowercase() as u8)
            && crate::tables::is_english_prefix(&self.diff.raw_chars)
            && !Self::is_english_suffixed_doubled_key(raw)
            && !self.is_code_token()
    }

    /// A hit AFTER the cancelled pair ("possi" in "possition") has no
    /// end-of-word double snapshot. Only undo that hit when replay dropped
    /// exactly the cancelled letter, never other characters or modifiers.
    fn reveals_tone_cancel(&self, hit_len: usize, replay: &Self) -> bool {
        let raw = &self.diff.word_raw;
        if !self.diff.word_had_cancel
            || !replay.diff.word_had_cancel
            || !raw.iter().all(char::is_ascii_alphabetic)
            || self.is_code_token()
            || crate::tables::is_english_doubled_key_prefix(raw)
        {
            return false;
        }
        let Some(i) = raw[..hit_len]
            .windows(2)
            .rposition(|p| Self::ends_with_doubled_tone_key(p, self.mode))
        else {
            return false;
        };
        if i + 2 == hit_len
            || !raw[..i]
                .iter()
                .chain(&raw[i + 1..])
                .copied()
                .eq(replay.diff.prev_rendered.chars())
        {
            return false;
        }
        // Once a full doubled spelling was plausible, an unknown extension
        // alone is not evidence of a cancel ("coffee"+"shop", "diffi"+"ng").
        // Accept a viable continuation ("positi") or an already complete
        // alternative at the hit ("care" in "carreless", "cafe" in "caffeteria").
        let stem = &replay.diff.prev_rendered[..hit_len - 1];
        raw.len() <= MIN_DOUBLED_WORD_LEN
            || crate::tables::is_english_prefix(&replay.diff.raw_chars)
            || replay.cancel_render_is_english_word()
            || crate::tables::is_english_context_word(stem)
            || crate::tables::is_vietnamese_loanword(stem)
    }

    /// Re-open a sticky word when it leaves the dictionary and replay
    /// reveals an explicit tone cancellation or ONE Vietnamese syllable.
    ///
    /// The dictionary fires per keystroke, so a dictionary word that is a
    /// prefix of a common Vietnamese keystroke sequence pins the rest of the
    /// word to raw ("soon" + "g" → "soong" instead of "sông"). Once the
    /// extended word can no longer become an English word, the raw
    /// passthrough is no longer what the user meant.
    ///
    /// Runs a scratch replay of the word with the override disabled: only
    /// reached while `english_sticky` is set, never on the normal path.
    pub(crate) fn word_reopens_as_vietnamese(&self) -> bool {
        // The raw keystrokes no longer describe the whole word (its prefix
        // was committed mid-word) - re-opening the tail would rewrite text
        // the raw does not cover.
        if self.diff.word_raw_overflowed {
            return false;
        }
        // Still English-dict material: the word may yet become an English
        // word ("soone" → "sooner"), so keep the raw passthrough.
        if crate::tables::is_english_override(&self.diff.word_raw)
            || crate::tables::is_english_prefix(&self.diff.word_raw)
        {
            return false;
        }
        // Only a word the dictionary actually hijacked re-opens: a proper
        // prefix of it must still be a dictionary word. Once the user has
        // backspaced below that word ("mass" ⌫ → "mas"), the tail is not a
        // dictionary continuation but a deliberately deleted word - restoring
        // it would resurrect text the user has already removed.
        let n = self.diff.word_raw.len();
        let Some(hit_len) = (4..n).find(|&len| {
            let prefix = &self.diff.word_raw[..len];
            crate::tables::is_english_override(prefix)
                || (self.diff.word_had_cancel
                    && len >= MIN_DOUBLED_WORD_LEN
                    && crate::tables::is_english_doubled_key_word(prefix))
        }) else {
            return false;
        };
        let mut scratch = self.scratch_word_engine();
        for &c in self.diff.word_raw.iter() {
            let _ = scratch.feed_diff(c);
        }
        // A V-C-V split inside the token glued several syllables together,
        // which a single Vietnamese word never is.
        if !scratch.committed_text_diff().is_empty() {
            return false;
        }
        let render = scratch.current_output_diff();
        if render.is_ascii() {
            return self.reveals_tone_cancel(hit_len, &scratch);
        }
        // The render must be a complete Vietnamese syllable, not the marks
        // the pipeline applied to an English word ("law" → "lă").
        if crate::restore::rendered_syllable_needs_restore(&render) {
            return false;
        }
        scratch.is_valid_vietnamese()
    }

    /// Pop the last raw keystroke of the current word.
    ///
    /// Drops the saved English fallback once the word shrinks below the
    /// dictionary word it was armed for: the saved pipeline snapshot no
    /// longer matches the typed prefix, so restoring it would rewrite text
    /// the user has already deleted.
    #[inline]
    pub(crate) fn pop_word_raw(&mut self) -> Option<char> {
        let popped = self.diff.word_raw.pop();
        if self.diff.word_raw.is_empty() {
            // The word is gone: so is any cancel it contained.
            self.diff.word_had_cancel = false;
            self.diff.word_had_modifier_cancel = false;
        }
        if let Some(fb) = self.diff.english_fallback.as_ref() {
            if self.diff.word_raw.len() < fb.word_len {
                self.diff.english_fallback = None;
            }
        }
        popped
    }

    #[inline]
    pub(crate) fn is_single_consonant_appended_slice(
        raw: &[char],
        last_valid_raw_len: usize,
    ) -> bool {
        if raw.len() != last_valid_raw_len + 1 {
            return false;
        }
        let ch = raw[last_valid_raw_len];
        !Self::is_ascii_vowel(ch as u8)
    }

    /// Find the raw index where the coda starts (index past the last vowel).
    /// If there is no vowel, the whole slice is treated as onset/coda.
    #[inline]
    pub(crate) fn raw_coda_start(raw: &[char]) -> usize {
        let mut last_vowel = None;
        for (i, &c) in raw.iter().enumerate() {
            if Self::is_ascii_vowel(c as u8) {
                last_vowel = Some(i);
            }
        }
        last_vowel.map(|i| i + 1).unwrap_or(0)
    }
}

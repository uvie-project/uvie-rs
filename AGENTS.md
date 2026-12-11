# AGENTS.md — uvie-rs Engine

## Build & Test Commands

```bash
rtk cargo build --release          # Build the engine
rtk cargo test --release           # Run engine tests
rtk cargo test --workspace         # Engine + uvie-host tests
rtk cargo bench --bench perf -- --warm-up-time 1 --measurement-time 3  # Benchmarks
```

### Workspace layout

The repo is a Cargo workspace. The root package is the `uvie` engine
(`no_std`-capable, zero dependencies; `crates/` is excluded from the
published package). `crates/uvie-host` is the platform-independent host
policy crate (`publish = false`, depends on `uvie` + serde/serde_json).

- `cargo build` / `cargo test` at the root still target only `uvie` (the
  workspace root package is the default member), so uvie-mac's `build.sh`
  keeps finding `target/release/libuvie.a`.
- Use `--workspace` for the full build: `cargo test --workspace`,
  `cargo clippy --workspace --all-targets`.
- `uvie-host` owns the portable half of uvie-mac's event tap: `Pass`/
  `Consume` dispatch, `InputAction` plans, macros, per-app language
  memory, and the `KeyEvent` model. Platform front ends keep what cannot
  be portable: the event source (CGEventTap / WH_KEYBOARD_LL / evdev),
  the injection strategy, app identity and classification, accessibility
  injection, global hotkeys and layout monitoring.
- `uvie-win` and `uvie-linux` consume it as a git dependency on the same
  tag as `uvie`, so engine and host policy can never skew.

### Benchmark suite (scenario-based, 2026-09)

`benches/perf.rs` benchmarks the engine's own APIs only — no `vi` crate
comparison. One criterion iteration = one natural typing unit; group names
match the scenario table: `compound_word/nghieengs` (→ nghiếng),
`random_keystroke_sequence/seeded_32`, `worst_case_deep_syllable/dduwowcj`
(→ được), `mixed_typing/viet_english` (dict-override words),
`rapid_backspace_burst/burst` (type + full backspace walk),
`english_passthrough/ghost`, `feed/legacy`. `Throughput::Elements` reports
keystrokes so per-keystroke cost is comparable across scenarios.


## Architecture

The engine has two APIs:
- **`feed()`** — legacy non-diff API (used by benchmarks as `type_seq`)
- **`feed_diff()`** — diff API (what the Swift app actually calls via FFI)
  - Returns `(backspaces, suffix)` — minimal edit instructions
  - Tracks `prev_rendered` (on-screen) vs `out_buf` (engine output)
  - V-C-V split: auto-commits first syllable when a vowel starts a new one
- **`edit_at_caret_diff(caret_back, ch)`** — post-commit word editing
  (LabanKey-style; FFI `uvie_engine_edit_at`)
  - The host tracks the caret distance (`caret_back`, screen chars) back to
    the end of the NEWEST committed word (positive = left of it). Each ring
    entry (cap 8) = raw + rendered + `gap`, the separator chars on screen
    right after that word. Word-end offsets: `end(0) = 0`,
    `end(k+1) = end(k) + rendered_len(k) + gap(k+1)`. The edit fires when
    `caret_back` EXACTLY matches a word end or lands strictly inside a word
    (mid-word edit); anything else returns None and the host feeds normally.
  - Separators: `commit_diff` on a composing word pushes it with gap 0; an
    idle `commit_diff` records nothing (no phantom words). The host reports
    every separator it lets the app insert with `note_separator()` and every
    one it deletes with `remove_separator()`; `trailing_gap()` is the newest
    word's gap (the host only types a new word at `caret_back ==
    -trailing_gap`, otherwise it resets). `feed_diff(boundary)` = commit_diff
    + note_separator + the char, so punctuation never wipes the ring.
  - Returns `(backspaces, forward_deletes, suffix)`. Word-end edits get
    `forward_deletes = 0` and `suffix` = the diffed tail; mid-word edits
    rewrite the whole word: `backspaces` = rendered chars left of the
    caret, `forward_deletes` = the old word's tail (chars right of the
    caret — the host must remove them first), and `suffix` = the full
    re-rendered word, posted after the deletions. The caret ends at the
    edited word's end; the host re-anchors with `last_caret_back_after_edit()`
    (FFI `uvie_engine_last_caret_back`).
  - The target entry is updated IN PLACE (no entry is popped, newer words
    stay editable) and the engine stays IDLE. The new raw is rendered on a
    scratch engine; only the dictionary applies to it (the restore-raw and
    context rules judge finished words, not in-place edits).
  - `delete_char_at_caret(caret_back)` (FFI `uvie_engine_delete_char_at`):
    an idle Backspace at a word end is a NATIVE one-char delete — the host
    passes the key through (one visible char per press, no synthetic
    delete+retype racing the key repeat) and the engine only shrinks that
    word's tracked text so it stays editable. The new raw is
    `canonical_raw(rendered)`: each rendered char re-encoded as the keystrokes
    that type it in the current method (Telex â=aa ă=aw ê=ee ô=oo ơ=ow ư=uw
    đ=dd, tones s f r x j; VNI a6 e6 o6 a8 o7 u7 d9, tones 1..5), tone keys at
    the END of the word, case preserved ("Ê" = "EE"). The entry stays editable
    only when those keys render back to the text exactly; otherwise
    `editable = false` — geometry kept, edits on it decline (English "wa"
    would re-render as "ưa"). A word that becomes empty is removed and its
    gap merges into the older neighbor. `caret_back` is unchanged: the deleted
    char is left of the caret, so the caret and the anchor shift together.
  - Mid-word placement (`edit_mid_word`): the entry's raw is replayed on a
    scratch engine to recover each V-C-V syllable boundary and rendered
    span. Tone/modifier keys apply at the END of the caret's syllable raw
    (UniKey semantics: 's' inside "viet" → "viết"); literal keys insert at
    the caret's exact position inside the word raw. Edits at the word's
    first raw key, keys that would only expand an already-resolved
    nucleus, and positions the replay can't place all decline.
  - Cost: zero on the per-keystroke hot path; the ring push is two small
    buffer copies once per space. The scratch replay only runs on edits.
  - Supersedes the older `edit_newest_diff`/`uvie_engine_edit_newest` API
    (removed): it only handled appending to the newest committed word,
    while `edit_at_caret_diff` covers all 8 ring entries plus mid-word
    positions.

## Performance Hotspots (measured 2026-07-03)

### Bottleneck: String (OutBuffer) clones on diff path
The `std` build uses `OutBuffer = String` (heap). Every `feed_diff` call
was cloning Strings 3-5 times. Fixed by using `mem::swap`/`mem::take`
and scratch buffers in `DiffState`.

### Bottleneck: `handle_telex_w` SylBuf clones
Was cloning the entire SylBuf (24 × Syl = 192 bytes) per candidate.
Fixed by snapshotting only the changed entry + restoring on failure.

### Bottleneck: `rerender_chars` creating new engine
Was allocating a fresh `UltraFastViEngine` on every V-C-V split.
Fixed with a `thread_local` scratch engine.

### Bottleneck: `diff_into` double char counting
Was calling `.chars().count()` twice. Fixed with single-pass counting.

## Performance Results (cumulative, 3 optimization rounds)

| Benchmark | Original | After Round 1 | After Round 2 | After Round 3 | Total |
|-----------|----------|---------------|---------------|---------------|-------|
| diff_short/phoos | 569 ns | 371 ns | 336 ns | 307 ns | **-46%** |
| diff_workaround/chuaw | 637 ns | 458 ns | 407 ns | 374 ns | **-41%** |
| diff_workaround/ngieengx | 1.18 µs | 814 ns | 733 ns | 674 ns | **-43%** |
| diff_sentences/long | 10.2 µs | 7.18 µs | 6.41 µs | 5.99 µs | **-41%** |
| diff_backspace/medium | 4.70 µs | 3.13 µs | 2.62 µs | 2.41 µs | **-49%** |
| diff_backspace/long | 4.54 µs | 3.11 µs | 2.63 µs | 2.41 µs | **-47%** |

### Accuracy Improvement (2025-01)
Data-driven testing with 30k Vietnamese Telex pairs:
- **Before**: 89.42% pass rate (3211 failures)
- **After**: 99.98% pass rate (6 failures — rare edge cases like `huow`→`huơ`)

Key fixes:
- Allow `e+tone+e` after consonant onsets (`befe`→`bề`, `biecse`→`biếc`)
- `cleanup_literal_tone_after_circumflex`: remove tone keys stuck in coda
  after circumflex is applied to an intermediate nucleus
- `cleanup_coda_tone_keys`: remove tone keys stuck in coda after `w` modifier
  transforms an intermediate nucleus into a valid one
- Silent `w` consume when all candidates have horn (`chuwongw`) or no valid
  candidate exists (`buwouw`)
- Circumflex validity check in `handle_vowel`: revert if result is invalid
  (`khoafo`→`khoào` instead of passthrough)
- Added missing triphthongs: `uây`, `oeo`, `uêu`
- `apply_coda_tone_rule`: added `oo` diphthong, fixed `n>=3` check
- `F_LITERAL` passthrough: check `is_valid_vietnamese()` before `F_LITERAL`
  (fixes `booongs`→`boóng` after triple-cancel)

Trade-off: ~40% regression on short benchmarks (~130ns/keystroke) due to
added `is_valid_vietnamese()` checks. Sentence/backspace benchmarks
remain faster than original baseline.

### Accuracy Improvement (2026-09): rhyme-level coda validation + /uə/ tone resolution
Follow-up to the hiatus fix, auditing the engine's accepted syllable space
against the hieuthi all-Vietnamese-syllables reference list (17,974):

1. **`rhyme_coda_compatible`** (`src/tables/nucleus.rs`) — rhyme-level
   (nucleus + coda) table replacing `nucleus_allows_coda` at both call sites
   (`is_legal_syllable`, `is_valid_vietnamese`). Encodes per-vowel coda
   restrictions: i/y take nh/ch not ng/c (`bings`→`bíng` fixed), ơ only
   m n p t (`sowrng`→`sởng` fixed), ư no p/nh/ch, ê keeps ng (ref has
   "êng"), diphthong sets per the standard rime table. Growth intermediates
   stay typeable: `c` accepted for e/o/u/i/y (c→ch, e→ê via oo, u→ư via w) —
   the data-driven scrambled tone-key encodings (`bicjh`→`bịch`,
   `becehj`→`bệch`) transit through those states. Relaxed-mode `g`/`h`
   shorthands bypass the check (teen code, "đawjh"→"đặh").
2. **/uə/ tone resolution** (`resolve_uo_rhyme_tone` in `src/tone_handler.rs`,
   called from `apply_coda_tone_rule`): plain [u,o] + consonant coda + tone →
   the second vowel takes the circumflex and carries the tone. Fixes the
   natural typing order `thuocs`→`thuốc`, `muons`→`muốn`, `nguonf`→`nguồn`,
   `thuocj`→`thuộc` (previously "thúoc"/"múon" — the tone landed on the u).
   The scrambled pair orders ("thuocos") already worked via the oo-merge.
   NOTE: the /uə/ rhyme is ALWAYS written uô when closed (thuộc = u+ộ, no
   horn — verified against the 22k list) and uơ (horn on the o only) when
   open (thuở). The horn form ("thưởng"/"xướng") requires the w key
   ("xuongsw"→"xướng" per the pairs data; "xuongso"→"xuống" without it).
3. **Triple-cancel guard** (`handle_vowel`): a toned circumflex vowel is a
   resolved rhyme (ố/ồ/ậ), not a user-typed "aa" — absorb the repeated
   vowel instead of cancelling ("thuocso" stays "thuốc").
4. Updated `mid_nucleus_tone_with_various_codas` vehicles: "thajach"→"thậch"
   and "iejech"→"iệch" used rhymes that don't exist (â+ch, iê+ch — iê takes
   c not ch); replaced with valid rhymes (â+ng, ê+ch "lệch").

### Accuracy Improvement (2026-09): open /uə/ "uơ" + deferred ư promotion
Fixes the last 6 telex_pairs failures ("huow"→"hươ" vs data "huơ") and 2
round-trip failures ("thuở", "đời thuở"):

1. **`['u','ơ']` nucleus** (tone_idx 1): the /uə/ OPEN rhyme is written "uơ"
   with the horn on the o only, plain u ("thuở", "huơ").
2. **Deferred ư promotion** (`try_apply_w_non_cancel`): u + w horns the o
   WITHOUT promoting the u. The promotion fires immediately only when the
   [u,ơ] is not a final open syllable — a coda or a trailing nucleus vowel
   follows ("buonw"→"bươn", "buoiw"→"ươi", "thuocws"→"thước"); a bare open
   "huow" stays "huơ". `promote_uo_horn_rhyme` (composing.rs) handles the
   coda-arrives-later order ("thuowcs"→"thước") and the triphthong
   completion ("huowi"→"hươi", "huowu"→"hươu").
3. **Circumflex→horn swap** (the 'o' branch): a resolved uô form + w → the
   /ɨə/ interpretation ("thuocsw"→"thước", "xuongsw"→"xướng",
   "dduongwf"→"đường").
4. **-ech resolution** (`resolve_ech_rhyme_tone`): plain [e] + coda "ch" +
   tone → the e takes the circumflex ("lechj"→"lệch" — the -ech rhyme is
   always written "êch" when toned; sắc/nặng only, 20+ words). [e]+ch is a
   growth intermediate (e→ê via the second e); [e]+ch with huyền has no
   words → passthrough.
5. Updated locked expectations to the open-form semantics: "huow"→"huơ",
   "huows"→"huớ", "uow"→"uơ", "uowj"→"uợ" (the ư promotion needs a
   following coda/vowel).

telex_pairs: 0 failures (was 6). round_trip: 158 (was 160).

Known remaining trade-offs: `thecs`→`théc` (the c→ch growth intermediate
accepts a toned state; needed for the scrambled pairs), `boong`→`bông` /
`xoong`→`xông` (oo→ô is fundamental Telex, same as UniKey), `dust`→`dút` in
the legacy feed() API (dict override handles it in the app's feed_diff path).

### Accuracy Improvement (2026-09): orthography-gated V-C-V + rime table cleanup
Two changes grounded in the standard Quốc Ngữ rime inventory (Vietnamese
orthography; "Các vần trong tiếng Việt"):

1. **Hiatus rule in the V-C-V split** (`src/diff/core.rs`). A syllable
   boundary inside a written token must fall on a consonant (the next
   syllable's onset) — vowel-to-vowel hiatus never occurs inside a
   Vietnamese token; any V-V sequence must be a single nucleus. The split
   now only fires when `find_split_point` returns an index before the new
   vowel (`split < len - 1`). Fixes `ressearch`→`rếarch` (the split
   resurrected the double-cancelled sắc as a committed `rế` syllable) and
   `theeo`→`thêo`. Consonant splits (`neebo`→`nêbo`, `toocaa`→`tôcâ`) are
   unchanged.

2. **Removed non-standard "(rare)" nuclei** (`src/tables/nucleus.rs`):
   `êo`, `ôu`, `ơu`, `ưo`, `io`, `ău`, `ăy` — zero attestations in the 22k
   word list and absent from the standard rime whitelist. These let English
   input render as fake Vietnamese (`theeo`→`thêo`, `keeo`→`kêo`,
   `tawuf`→`tầu`). Transient states (`uu`→ưu, `uo`→ươ precursor, `âo` for
   `naaos`→nấo, `oo` engine extension) are kept. Note: standard Telex maps
   `auw`→`âu` (UniKey-compatible); the engine currently consumes the `w`
   and passes through `au` — a possible future compatibility improvement.

Tests: `tests/orthography_tests.rs` (hiatus, passthrough, locked V-C-V).
Updated locked expectations in `bugfix_tests.rs` (`keeo`→passthrough),
`vcv_tests.rs` (`auw`→`au`), `word_boundary_tests.rs` (`dauw`→`dau`).

### Accuracy Improvement (2026-10): centering-diphthong post-coda tones + onset-exact V-C-V
UniKey/EVKey accept a tone key after the coda of a centering-rhyme word —
`tiens`→`tiến`, `viets`→`viết`, `tiengs`→`tiếng`, `tuans`→`tuấn`,
`hues`→`huế`, `kieux`→`kiễu`, `duocs`→`duốc` — but the engine previously
kept the key literal because the plain nucleus (`ie`, `ye`, `ue`, `ua`,
`eu`, and the triphthongs `ieu`, `yeu`, `uye`, `uoi`, `uay`, `ueu`) was
never legal in `is_valid_vietnamese`. Three pieces, mirroring the /uə/
(`resolve_uo_rhyme_tone`) and -ech precedents:

1. **Transient plain nuclei** (`src/tables/nucleus.rs`): the plain-vowel
   forms are legal nuclei, with `rhyme_coda_compatible` rows that only
   accept codas real words take (ie/ye→m n ng p t c; ue→m n nh p t ch c;
   ua→m n ng t c). An OPEN `ie`/`ye` nucleus stays INVALID in
   `is_valid_vietnamese` — iê/yê are always-closed written rhymes, so an
   open vowel pair can never take a tone key (`iej` stays literal;
   "tiens"→"tiến" is the only useful reading).
2. **`resolve_centering_rhyme_tone`** (`src/tone_handler.rs`, called from
   `apply_coda_tone_rule` before the modern-orthography early return):
   a toned plain centering nucleus resolves to the written circumflex
   form — ie/ye/ue/ua→ê at index 1, eu→ê at 0, ieu/yeu/uye/uoi/uay/ueu
   per the written accent — only when the nucleus has no horn/circumflex
   already (explicit `iee`/`woo` spellings are untouched).
3. **Onset-exact `find_split_point`** (`src/diff/utils.rs`): the V-C-V
   boundary is now the longest suffix of the consonant run that is a
   legal Vietnamese onset, not the run's first consonant. A tone key
   consumed mid-word stays inside syllable 1 (`neefbo`→`nềbo` was
   `nêfbo`); digraph onsets (`tr`, `ng`, `gh`) still travel together.
   Trade-off: sequences like `afghan` now render `àgha` mid-word (the
   'f' resolves as a tone on 'a' + `gh` onset) — an accepted loss since
   f/j/w/z are never Vietnamese consonants, and the dictionary override
   (18,039 words) restores them on completion.

### Accuracy Improvement (2026-08)
Onset↔nucleus distribution check (`onset_nucleus_compatible` in
`src/tables/onset.rs`). Vietnamese has a hard complementary distribution
for the palatal/velar series — `c`/`k`/`q` and `g`/`gh`/`ng`/`ngh`:
- `gh`/`ngh` only before `i`/`e`/`ê`
- `k` only before `i`/`e`/`ê`/`y`; `c` only before `a`/`ă`/`â`/`o`/`ô`/`ơ`/`u`/`ư`
- `g` before back vowels + `i` (standalone `gi`); `ng` before back vowels
- `q` only as the `qu` glide (length-1 `q` with a nucleus is invalid)

Without this, `is_valid_vietnamese` accepted e.g. `gh`+`o` as valid, so a
tone key inside an English word produced invalid Vietnamese such as
`ghost`→`ghót`. Now `gh`+`o` is rejected → `ghost` passes through. Wired
into both `is_valid_vietnamese` (`src/validation.rs`) and
`is_legal_syllable` (`src/tables/mod.rs`). No Vietnamese regression
(Telex pairs 99.98%, 22k round-trip 99.29% unchanged); English passthrough
improved 94.45%→94.63%.

Note: English words that produce *phonotactically valid* Vietnamese
syllables (e.g. `character`→`chẩcter`, `safari`→`sầri`, `reset`→`rết`)
cannot be passed through without a dictionary — the cross-tone
double-vowel circumflex path (`a`+tone+`a`→`â`) is required for valid
Vietnamese (`befe`→`bề`, `sầm` via `safam`). Restricting it regresses 851
Telex pairs. A dictionary-based check is the only clean fix.

### LabanKey-style English handling (2026-11)
Four layers, all gated by `set_english_override` (the host's "check
spelling / restore English" setting):

1. **Dictionary regeneration** (`examples/gen_dict.rs`): a word is excluded
   only when its render is ONE real Vietnamese word — a glued multi-syllable
   render ("after"→"àtẻ", "water", "master") is never a Vietnamese token.
   Common (top-20k) words whose Vietnamese reading needs a NON-adjacent
   double (â/ê/ô without "aa"/"ee"/"oo", đ without "dd") win as English:
   reset, there, these, here, theme, refer. The output is the union with the
   previous table.
2. **Restore raw at commit** (`commit_diff` → `should_restore_raw_on_commit`,
   `src/restore.rs`): a finished token that needed a V-C-V split, or whose
   syllable is impossible (open ă/â/iê/yê/uô/ươ/uâ/oă/uyê, huyền/hỏi/ngã on
   a c/ch/p/t coda, a vowel in the coda) shows its literal keys
   ("law"→"law", "dawf"→"dawf"). Plain-letter differences (double-key
   cancels: "masster"→"master", "off"→"of") and consonant-only teen code
   ("đc", "đt") are kept. The committed-word ring survives the restore, so
   post-commit editing still works ("dawf " + edit 'n' → "dằn").
3. **Sentence context** (`should_restore_context_english`,
   `src/tables/english_context.rs`, generated by `examples/gen_context.rs`):
   when the newest committed word is English on screen (rendered == raw and
   in `ENGLISH_CONTEXT_WORDS` / the override table / the ambiguous table), a
   word in `ENGLISH_AMBIGUOUS_WORDS` (how, is, best, here, most...) is
   restored at commit. Restored words chain ("what is best"). Loanwords mixed
   into Vietnamese (ok, file, email, test...) never switch context; "than"
   stays Vietnamese, "the"/"hi" are forced context words.
4. **Re-open hijacked words** (`word_reopens_as_vietnamese` /
   `reopen_as_vietnamese`): the per-keystroke override used to pin common
   Vietnamese keystrokes to raw when a dictionary word was their prefix
   ("soon"+"g", "meet"+"j", "laws"+"m"). Once the extended word is no longer
   dictionary material and a scratch replay renders ONE complete valid
   syllable, the word is replayed as Vietnamese (sông, mệt, lắm, gấp, bột,
   Lắk). Only fires while `english_sticky` is set.

Measured (single words, commit included): top-20k English wrong 845 → 348
(the rest are real-word collisions — "test"→"tét", "moon"→"môn" — which the
context rule fixes inside English sentences); Vietnamese 22k syllables typed
with tone-at-end and tone-before-coda orders: 98 → 70 mismatches (remaining:
hoà/hòa orthography style, boong/xoong, and roots/boots/keeps which stay
English because they prefix dictionary words).

### English accuracy round 2 (2026-11)
Replaces the sentence-context rule (layer 3 above) and adds three commit-time
rules; all gated by `set_english_override`, none on the per-keystroke path:

- **Rarity-scored ambiguous words** (`should_restore_ambiguous_english`):
  `ENGLISH_AMBIGUOUS_WORDS` (top-20k English words whose render carries marks)
  stores a Vietnamese score = how often the render appears as a token in the
  22k list (í 3, ò 1, tét 2, ít 21, môn 27). Score 0 → English everywhere;
  score <= 5 after a neutral previous word → English; otherwise English only
  after an English previous word. Loanwords (`VIETNAMESE_LOANWORDS`: ok, file,
  test...) count as Vietnamese context.
- **Retroactive fix** (`retro_restore_english`): when a committed word is
  English, up to 3 older ambiguous words (score <= 25, one separator apart)
  are restored too and the commit plan rewrites the span ("this is a test").
  An ALL-CAPS acronym or a code identifier is NOT English proof: it commits
  its letters/keys but restores nothing in front of it ("car CI/CD" stays
  "cả CI/CD", "nos goij API" stays "nó gọi API"). `prev_word_kind` reads such
  a word as Neutral, so it is no English context for the next word either
  ("API cos" → "API có").
- **Doubled tone keys**: superseded by "A cancel is final" below — the
  doubled-key word list no longer restores at the boundary; words of 5+
  letters in it show their double while typing instead.
- **ALL-CAPS acronyms**: 2..=5 capitals whose render is not a common
  Vietnamese syllable stay literal (JIRA, AX, OS); "VIỆT NAM" is kept.
- **Code tokens**: `note_separator(ch)` records the separator char;
  `commit_with_boundary_diff(boundary)` (FFI `uvie_engine_commit_with`) knows
  the char that ends the word. Words glued after `_` `` ` `` `=` `\` `@` `$`
  or a glued `.`, or ended by `_` `` ` `` `=` `\` `@`, stay literal
  (`feed_diff`, `raw_chars`). Brackets, `#`, `<>`, `(`, `/`, `-`, `:` are
  normal Vietnamese punctuation and never trigger.

Measured with `crates/uvie-host/examples/zz_corpus.rs` (17k words of English
prose): 601 → 142 wrong words; Vietnamese prose (`zz_vi.rs`) unchanged.

**Host contract:** a commit plan must reach the app BEFORE the separator key.
A macOS CGEventTap delivers a passed-through key before anything it posts, so
uvie-mac consumes the boundary key whenever the plan is non-empty, applies
the plan, then re-posts the separator (text for Space/punctuation, the
original keycode + flags for Enter).

### A cancel is final (2026-12)
Bug: "usser" showed "user" while typing (the second `s` cancels the sắc) but
Space turned it back into "usser"; "err" → "er" → "err", "massk" → "massk".
Root cause: the commit-time English rules (dictionary, doubled-key word list,
the suffixed doubled-key stem rule "uss"+"er", restore-raw, ambiguous) read
`word_raw`, which still holds the cancelled key, so the boundary re-inserted
a key the screen had already dropped — whichever rule happened to match.
The fix is one invariant, not per-word rules (tests:
`tests/cancel_is_final_tests.rs`, a property check over 40k English words,
every 22k syllable + doubled tone key + tail, and 30k random sequences):

- **Commit** (`commit_with_boundary_diff`): when a double-press tone cancel
  fired and the screen shows the pipeline's plain-letter/digit render
  (`cancel_kept_on_screen`: not a sticky dictionary word, no Vietnamese marks
  left elsewhere in the word), only the code-token rules may restore the keys
  (`should_restore_code_token`: glued code chars, URL, camelCase, j/f/z
  onset — they undo every transform of a literal token). Dictionary,
  contraction, doubled-key, hyphen, restore-raw and ambiguous rules are
  skipped. "usser" → "user", "err" → "er", "off" → "of", "ra11a" (VNI) →
  "ra1a". A third press types the literal double ("offf" → "off").
- **English doubles show while typing**: a cancelled word of 5+ letters that
  is in `ENGLISH_DOUBLED_KEY_WORDS` (and whose collapsed render is not itself
  English) fires the per-keystroke override like the dictionary does
  ("chess", "sorrow", "darkness" show their double at the second key, never as
  a surprise at Space). Shorter words are syllable-sized and keep the cancel.
- **Leaving the dictionary re-applies the cancel**: the sticky fallback
  (`english_fallback`) no longer requires the tail to read as Vietnamese.
  A consonant tail that makes the word neither a dictionary prefix nor a
  doubled-key-word prefix (`is_english_doubled_key_prefix`) re-renders the
  word with the cancel: "massk" → "mask", "masst" → "mast", "masss" → "mass".
  Vowel/non-letter tails stay English ("diff"+"ed" via the list, "masses").
  Trade-off: compounds outside both lists collapse ("passkey" → "paskey";
  type "passskey").

Measured on the first 30k English corpus words: 50 fewer Space-time rewrites
(183 → 133, the rest are restore-raw of marked renders); 4 words change
(off, err, oss, ess now commit the cancel). Syllable audit unchanged.

### Accuracy round 3 (2026-11)
Measured on `crates/uvie-host/tests/data/vi_mix*.txt` (100 chat/tech
Vietnamese sentences, tone typed at the end and after the vowel; locked to 0
wrong by `vi_corpus_tests.rs`) and a 17k-word English/tech prose sample.

- Top syllables restore only after a curated English function word
  (`src/tables/english_manual.rs`) or a two-word English chain that contains
  one ("the best car"); "deploy server nó", "vào main, có" stay Vietnamese.
- Always-English tech words (test, list, host, cost, boost) restore in any
  context except "bánh tét".
- j/f/z onsets, camelCase tokens, URL/path tokens (`://`, leading `/`, `~/`,
  `./`, `x.y/`; tracked per whitespace token in `DiffState::note_token_char`),
  hyphen compounds with an English side, and contractions ("didn't") show
  their literal keys.
- A doubled-key stem plus an English suffix ("diffed", "diffs") restores.
- A word that fills the 24-key raw buffer switches to literal passthrough
  (`begin_raw_passthrough`) instead of dropping keys.

### Top Vietnamese syllables (2026-11)
The rarity score is an inventory count, not a frequency: the most common
particles score as rare there (nó 1, vẻ 7, sẽ 8, mã 22, cả 21, bú 0), so
"em nos" flipped "nó" back to "nos" and a later English word rewrote "vẻ".
`src/tables/vietnamese_top.rs` is the curated exception (434 hand-picked
syllables/particles, NFC lowercase, code-point sorted, case-insensitive
binary search; `is_top_vietnamese_syllable`):

- `prev_word_kind`: a top syllable that is not a curated English context word
  is Neutral when short ("em", "to") and Vietnamese when longer ("anh",
  "con"), before the English override/ambiguous/doubled-key checks.
- `should_restore_ambiguous_english`: a render on the list ignores the score
  (including the score-0 shortcut) and is restored only after an English
  previous word ("the car" → "the car", but "bus" → "bú", "em nos" → "em nó").
- `retro_restore_english`: a top-syllable entry is never restored, whatever
  its score, and `prev_word_kind` stops the walk there ("ver the" → "vẻ the",
  "nos the" → "nó the").

Known trade-off: an English word whose render is a top syllable is no longer
restored by the retro walk or by a neutral previous word ("car the" → "cả the",
"me too" → "me tô"). Keep English-heavy renders off the list: á, hơ, nơ, tô,
lơ, hót were removed because "as soon as", "how are you", "too", "host" need
them.

### Sentence context + hint (2026-11)
Mixed Vietnamese/English typing used to judge a word by the ONE word before it,
and a doubled modifier key never collapsed ("awware" stayed "awware").

**Cancel collapse.** A double-press cancel now leaves no trace in the word the
user meant. `DiffState::word_had_modifier_cancel` is set by every modifier
cancel — the `w` cancels (`handle_telex_w`), the circumflex triple-cancel
(`aa`/`ee`/`oo` in `handle_vowel`) and the `dd` revert — and
`effective_word_raw()` (src/diff/mod.rs) rebuilds the word's spelling by
replaying `word_raw` on a scratch engine and dropping the consumed key. Only a
doubled MODIFIER collapses: a doubled tone key is genuine English spelling
("off", "diffed", "mass", "coffee") and keeps every key. A consumed key only
counts as a cancel when it repeats the previous key, so a `w` the pipeline
swallowed for another reason ("browserclaw", "chuwongw") stays in the
spelling. The effective raw is what the dictionary override, the restore-raw /
ambiguous / plain-English rules, `commit_restoring_raw`,
`begin_raw_passthrough` and the ring entry all use: "awware" → "aware",
"awwa" → "awa" (composing too), "awwar" → "awar", "newws" → "news",
"aww" → "aw". A second `w` after a literal `w` in a syllable with no modifier
and no w-target is that cancel sequence ("neww" → "new"); a syllable that
already carries a modifier keeps both keys ("aaww", "eeww", "showw").

**Sentence context.** `DiffState::sentence_vi` is set when a committed word is
Vietnamese evidence: its render carries marks or đ and is a common/top
Vietnamese syllable whose keystrokes are not a known English word, or it is a
top Vietnamese syllable of 2+ letters that is not an English function word
("em", "anh", "nha", "cho"). It resets at a sentence boundary — `!`, `?`, a
newline (immediately) and `.` (deferred: the dot is a code/decimal dot when the
next word starts right after it, "a.b", or when the token is a URL) — and on
every reset. The sentence state lives outside `DiffState::clear()`: a commit,
the ring-preserving restore paths and `reopen_as_vietnamese` keep it, while
`reset_diff` (`clear_sentence`) drops it.

**Effective mode at commit** (`context_mode`): Vietnamese if `sentence_vi` or
the hint says Vietnamese, else English if the hint says English, else Auto
(today's rules). In Vietnamese mode the dictionary, ambiguous and retro rules
keep a render that is a common or top Vietnamese syllable; everything that
proves a non-Vietnamese token (code/URL/camelCase/j-f-z, acronyms, always-English
tech words, restore-raw for impossible syllables) still fires. In English mode
every `ENGLISH_AMBIGUOUS_WORDS` entry restores, score and top protection
ignored.

**Host hint.** `set_context_hint(ContextHint::{Auto,Vietnamese,English})`
(`uvie_engine_set_context_hint`) is the host's NaturalLanguage verdict for the
sentence it read from `sentence_text()` (`uvie_engine_sentence_text`) — the
current sentence's committed words with their separators, oldest first,
rebuilt from the ring and truncated to its 8 entries. The hint resets with the
sentence context.

Measured: English corpus (`zz_corpus`) 169 → 176 wrong (the sentence rule keeps
"if"→"ì", "must"→"mút" and stops the retro fix rewriting "thí" once a sentence
has a Vietnamese word); Vietnamese mixed corpus (`vi_corpus_tests.rs`) stays at
0 wrong. Tests: `tests/context_mode_tests.rs`.

### Syllable audit (2026-11): VNI deferred digits, gi+w, Caps Lock runs
`examples/audit_syllables.rs` types every distinct syllable of the 22k word
list (5,844) through `feed_diff` in 11 keystroke orders (Telex: tone at the
end / after the nucleus / inline / before the modifier, modifiers at the end,
tone then modifiers, single-w "uow", bare-w shorthand; VNI: tone at the end,
all digits at the end, tone after the nucleus), alone, inside a Vietnamese
sentence and inside a Caps Lock run, lower/Title/UPPER case, plus a backspace
round trip (type, erase k keys, retype). Failure rows go to
`/tmp/uvie_audit/*.tsv`. `examples/probe.rs` prints the screen after every
key (`<` = backspace). Run both before and after any change to the modifier
or commit rules:

```bash
rtk cargo run --release --example audit_syllables
rtk cargo run --release --example probe -- vni "tieng61 " "u7o77"
```

Fixed by the first audit (tests: `tests/audit_fixes_tests.rs`):

- **VNI modifier digits target the nucleus** (`src/modifier/vni.rs`), not
  the last buffer entry: "bien6" -> "biên", "tieng61" -> "tiếng",
  "duoc975" -> "được" (was literal for every digits-at-the-end spelling:
  1,998 of 2,961 syllables). Candidates are tried last to first with an
  `is_valid_vietnamese()` check; an adjacent vowel still takes the digit
  mid-growth; a digit with no target stays literal ("2024").
- **VNI "u7o7"**: the o is auto-horned after ư, so the second 7 is redundant
  and consumed ("chu7o7ng" -> "chương", was literal). [u,o]+7 follows the
  Telex w rule: both horned when closed, only the o when open ("thuo73" ->
  "thuở").
- **VNI double-digit cancel keeps the digit** ("a66" -> "a6", "d99" -> "d9",
  "u7o77" -> "uo7"; was "a"/"d"). Only a true double press of the SAME digit
  leaves it ("dd9" -> "d" and "aa8" -> "ă" are unchanged).
- **Telex bare `w` after the "gi" onset**: "giwx" -> "giữ", "giwowngf" ->
  "giường" (the i of a bare "gi" counted as the nucleus).
- **Caps Lock runs** (`should_restore_acronym`): a word right after an
  ALL-CAPS word whose render carries Vietnamese marks is the next word of
  the run, not an acronym ("TIẾNG VIỆT HUỆ"; 2,443 of 5,844 syllables were
  restored to raw keys). A lone caps word, or one after lowercase or ASCII
  text, keeps the acronym rule ("dùng JIRA", "API JIRA").

Remaining audit failures are deliberate: dictionary words that win over a
minority spelling ("boots", "keeps", "theme", "homo", "these", "there" - type
the modifier next to the vowel, "theem"), oo -> ô ("boong" needs "booong"),
and "kỉch" (hỏi with a ch coda is not a Vietnamese rhyme). The first word of
a Caps Lock run is still judged alone ("MANGS " -> "MANGS " when the syllable
is not a common one).

Performance: same-session A/B against master shows no measurable change. The
per-keystroke `ComposingSnapshot` (856 bytes) is 5-20% of `feed_diff`; it buys
O(1) backspace and was left alone (about 200 ns per keystroke in total).

### English Dictionary Override (2026-08, expanded 2026-10)
`src/tables/english.rs` — 18,039 common English words that produce garbled
Vietnamese+English hybrids (e.g. `character`→`chẩcter`, `safari`→`sầri`,
`good`→`gôd`, `book`→`bôk`). Sorted static `&[&str]` array with O(log n)
binary search — zero heap, zero dependencies, `no_std`-compatible.

The table is generated by `examples/gen_dict.rs`: a 100k-word English
corpus is typed through `feed_diff` with the override disabled; a word is
included iff its render differs from the raw word AND the render is not
valid Vietnamese — where "valid" means decomposable into real 22k words
(tone-aware) at consonant onsets, i.e. the same boundary the V-C-V split
produces. Candidates that would prefix-shadow a real Telex keystroke
sequence (from the 30k pairs file, e.g. "tojo" prefixing "tojot"→"tột")
are dropped unless the English word is common (top ~20k of the corpus) —
rare English loses to Vietnamese intent; common English wins, matching
the curated list's own precedent ("dust", "data"). Words ending in a
doubled tone key (ss/ff/rr/xx/jj) are dropped unless in the top ~10k:
the double key is the standard cancel sequence, and the 36 survivors
(`mass`, `pass`, `business`, …) keep working through the sticky
fallback documented below.

The feature can be toggled per engine (`set_english_override` /
`uvie_engine_set_english_override`, default on) so hosts can expose a
"restore English words" user preference.

The override fires **per-keystroke** (not just at word boundaries): as
soon as `word_raw` matches a dictionary word, the engine shows the raw
English word instead of the garbled Vietnamese transform. This means the
user sees "character" (not "chẩcter") while typing, before pressing space.

**Critical: state sync after override.** When the override fires, the
English word is committed to `diff_committed` and ALL composing state is
cleared (`raw_chars`, `key_log`, `buf`, `out_buf`, `prev_rendered`, etc.).
`word_raw` is preserved for future dict checks. This prevents ghost
characters when the user continues typing past a dict word (e.g. "good" →
"goodness"): without this, the V-C-V split would re-render the committed
portion from `raw_chars`, producing Vietnamese transforms ("gô") instead
of the English word ("good").

**Sticky English passthrough.** Once the override fires,
`diff.english_sticky` is set and the rest of the word passes through
raw — the tail is appended to `prev_rendered` and `word_raw` only
(`key_log` stays empty so backspace falls through to the committed-prefix
pop path). Without it the cleared suffix was re-transformed as fresh
Vietnamese, producing hybrids: `perm`+`ission`→"permision" (double-s
cancel ate a letter), `syst`+`ems`→"systém", `afric`+`ans`→"africán".
The flag clears on word boundary, commit, reset, and full-word erase
(typing Vietnamese resumes when the whole word is backspaced away).

**Sticky tail vs. the double-tone cancel.** A dictionary word ending in a
doubled tone key (`mass`, `pass`, `boss`, …) commits the literal raw, but
the pipeline's own raw is the *collapsed* form — the second key was the
standard Telex cancel (`mas`). Committing pins the rest of the word to
raw, which used to make the cancel untypeable for every such word
(`masster` stayed literal). Two pieces fix it generally:

- The override saves the pre-override pipeline state in
  `diff.english_fallback` (`EnglishFallback`: a `ComposingSnapshot` +
  `diff_committed` + the dictionary word's length) when the committed
  word ends with a doubled tone key (`ends_with_doubled_tone_key`) AND
  the pipeline actually collapsed a key (`raw_chars.len() <
  key_log.len()`, so a word like `class` whose `ss` stayed literal is
  not treated as a cancel).
- While that fallback is live, the word is re-opened as Vietnamese
  when: the tail's first key is a consonant (a vowel tail is English —
  `mass`+`ive`, `less`+`er`), the extended word is neither a dictionary
  prefix nor a doubled-key-word prefix, and the re-rendered word stays
  plain letters
  (`word_renders_plain`: no Vietnamese diacritics — `restlessness` must
  not become "rétlesnes"). Then `fallback_to_vietnamese` restores the
  saved state, replays the tail and diffs the raw text on screen to the
  Vietnamese render: `masster`→"master", `misster`→"mister",
  `Masster`→"Master". Dictionary words and prefixes always stay raw
  (`mass`, `massive`, `passport`, `password`, `passing`, `passkey`,
  `passcode`, `passthrough`, `misspeak`).
- Backspacing below the dictionary word clears the saved fallback
  (`pop_word_raw`) — the snapshot no longer matches the typed prefix and
  restoring it would rewrite deleted text.

Known trade-off (16 of the 235k Webster word list, all obscure except the
two noted): `<cancel-word>+less/ness/...` compounds that are not in the
dictionary render collapsed — `lossless`→"losless", `massless`→"masless",
plus archaic forms (`bassness`, `mossless`, `passless`, `tariffless`,
`mosstrooping`, …). They are structurally identical to `masster` at every
keystroke, so only dictionary coverage can separate them. The dictionary
still applies at the word boundary for the words it holds, and Escape
restores the literal keystrokes.

The diff API tracks a lossless `word_raw: CharVec<24>` buffer in
`DiffState` that survives V-C-V splits and double-tone-cancel (unlike
the lossy `raw_chars`). At each keystroke, if `is_english_override
(&word_raw)` returns true, the engine recomputes the diff from the
pre-keystroke screen to the raw English word, then commits the word and
clears composing state. `word_raw_string()` (FFI
`uvie_engine_raw_chars`) exposes the WHOLE word's keystrokes — hosts
need that for "Escape restores the literal input": `raw_chars_string`
only holds the composing syllable, so after a V-C-V split or a
dictionary commit it would restore a fragment (`master` → "ter"). It
returns EMPTY when the word outgrew the 24-keystroke buffer
(`word_raw_overflowed`): the prefix was committed mid-word, so the raw
no longer covers the render and the host must cancel instead of
restoring.

**Excluded** from the dictionary:
- Words whose transform is a real Vietnamese word (from 22k word list):
  `chaos`→`cháo`, `most`→`mót`, `boots`→`bốt`, `deeds`→`đế`
- Words whose V-C-V split components are all valid Vietnamese words:
  `banana`→`bân`+`na`, or whose whole render is a real word (`user`→`uể`
  — 's' is sắc on u, 'e' joins the uê nucleus, 'r' is huyền)

Backspace in override state: after the override, the English word is in
`diff_committed` and `prev_rendered` is empty. Backspace pops from
`diff_committed` (and `word_raw` simultaneously) via the existing
`key_log.is_empty()` fallback path. No special override check needed.

Performance: the per-keystroke clones (`committed_before`, `prev_before`)
are gated by `word_raw.len() >= 4` (minimum dictionary word length),
so the common path (1-3 chars typed) has zero overhead. The dictionary
binary search is O(log 18039) ≈ 15 comparisons. Benchmarks show no
significant change on short benchmarks, -1.3% to -1.7% improvement on
sentence benchmarks, and -6.8% to -8.1% improvement on backspace
benchmarks (the old backspace override check is now dead code).

### Accuracy Improvement (2026-11): cross-word rewrite safety
`retro_restore_english` and `commit_contraction` erase and retype text left
of the caret, so they only run when the ring describes that text exactly:

1. **Exact-separator tracking** (`CommittedWord::sep_uniform`): true while
   every gap char is the same; a `remove_separator` on a mixed gap sets
   `sep = '\0'` (unknowable). When the gap empties, `word_since_sep` resets
   and the next separator is glued to the word. A gap merge on word delete
   is uniform only when both sides shared one char.
2. **No rewrite across a control/unknown separator**: the retro walk breaks
   on `sep.is_control()` - newline (chat Enter already sent the line), the
   Break key's '\0', a mixed-gap leftover - in addition to `gap != 1`.
3. **Incomplete raw is never rebuilt**: `is_contraction` requires
   `prev.editable` and the retro `restorable` requires `entry.editable`,
   so an overflowed word (raw = tail) is never reconstructed.
4. **`cross_word_rewrite` flag** (`set_cross_word_rewrite`, default on,
   FFI `uvie_engine_set_cross_word_rewrite`, host
   `EngineSession::set_cross_word_rewrite` mirrored from
   `Dispatcher::edit_committed`): gates `retro_ok` and the contraction.
   Preedit hosts (ibus/fcitx) turn it off; single-word restores still run.
5. **Separator undo** (`SepUndo` stack, depth 4, plus `sep_base`):
   `note_separator` snapshots every field it mutates; the first separator
   also anchors `sep_base`, the exact post-word state.
   `remove_last_separator` (Backspace at the END of the newest gap) undoes
   exactly - `this, <` keeps the ',' known. Past depth 4 it falls back to
   `remove_separator` (position unknown), which clears the stack but keeps
   `sep_base`; EITHER path restores `sep_base` once the gap reaches 0, so
   token/code state never survives a fully deleted gap. The host never
   guesses: the dispatcher calls `remove_last_separator` only when
   `!caret_drift && caret_back == -trailing_gap` and resets on any other
   in-gap delete (Backspace, Forward Delete, control gaps, arrow drift).
   `sentence_vi`/`context_hint` restore only when the deleted separator had
   set `ends_sentence`. FFI `uvie_engine_remove_last_separator`.

### Round 1: Eliminate heap allocations
- `diff_into`: single-pass char counting (was double `.chars().count()`)
- `feed_diff_core`: `mem::swap`/`mem::take` instead of `String::clone`
- `handle_telex_w`: snapshot only changed Syl entry (was cloning 192B SylBuf)
- `rerender_chars`: `thread_local` scratch engine (was allocating new engine)

### Round 2: Stack-only OutBuffer + partition cache
- `StackStr<N>`: `[u8; N]` UTF-8 buffer with `Deref<Target=str>` via
  `from_utf8_unchecked` — replaces `String`, zero heap
- `SylBuf.version()`: increments on every mutation, enables O(1) cache
  validity check for `partition_syllable()`
- `partition_syllable()` cache: avoids 5-10 redundant O(n) scans per keystroke

### Round 3: Branch prediction
- `feed_diff_core`: check cheap conditions first before touching scratch buffers
- Skip `scratch_display` build on common path (not optimistic)
- Optimistic display only built when `is_optimistic` is true (rare)

## Key Design Decisions

- `OutBuffer = String` for `std`, `heapless::String<128>` for `no_std`
- `SylBuf` is a fixed `[Syl; 24]` array (stack, no heap)
- `CharVec<24>` for raw keystroke tracking (stack, no heap)
- `partition_syllable()` is called multiple times per keystroke — it's
  O(n) where n ≤ 24, so it's fast but could be cached
- `is_valid_vietnamese()` calls `partition_syllable()` internally
- Traditional orthography: tone on first vowel for open syllables (hoá),
  second vowel for syllables with coda (hoạt, đoán)
- `apply_coda_tone_rule()` fixes tone placement at render time

## Coda Shorthands (teen code)

The engine accepts two kinds of final-consonant shorthands, both rendered
**verbatim** (the typed char is kept, not converted):

| Shorthand | Stands for | Mode | Tone rule |
|-----------|------------|------|-----------|
| `g`       | `ng`       | `--relaxed-coda` toggle | any tone (like ng) |
| `h`       | `nh`       | `--relaxed-coda` toggle | any tone (like nh) |
| `k`       | `c`        | **always active**       | sắc/nặng only (like c) |
| `nk`      | `nh`       | **always active**       | any tone (like nh) |

The `k` / `nk` shorthands are always on (no toggle) to support common
teen code and province spellings: "đắk", "Đăk Lak", "đỉnk" (= đỉnh).
Implementation lives in `src/tables/coda.rs` (`is_legal_coda`,
`tone_allowed_for_coda`) — validation only, no rendering conversion.

## Benchmark Cases

Scenario-based groups in `benches/perf.rs` (see "Benchmark suite" above):
`compound_word`, `random_keystroke_sequence`, `worst_case_deep_syllable`,
`mixed_typing`, `rapid_backspace_burst`, `english_passthrough`, `feed`
(legacy API). The old `diff_*`/`compare_telex` groups (vi-rs crate
comparison) were removed when the suite was reworked.

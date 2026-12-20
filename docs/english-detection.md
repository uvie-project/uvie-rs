# English spelling and Telex ambiguity

Baseline: `c8edbbf` (includes the repeated-tone cancellation fix).
Decision: keep the existing language policy. Test new spellings separately
from the main English dictionary. Neither grammar model runs in the IME.

## What can be inferred from the keys?

There are 1,011 identical inputs with conflicting targets in the English
list and the Vietnamese Telex pairs. Examples include `been`, `car` and
`chaos`. Even a perfect validator cannot infer both intended outputs for
the same keys in an empty context. This also affects common words: 15 of
the first 100 entries conflict. A grammar rejection is evidence against one
Vietnamese syllable, not proof of English or permission to undo a cancellation.

The offline audit scores exact output, not the probability that a person
intended English. Each input starts with a fresh Telex engine. The engine
column includes a space commit. The word-list-free models start with
English overrides disabled and read the display before the separator.

| Correct outputs | Total | Baseline | Spelling branch | Overrides off | Grammar | Guarded | Hybrid |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Vietnamese pairs | 30,337 | 30,177 | 30,177 | 30,244 | 30,244 | 30,244 | 30,177 |
| English list | 97,592 | 95,827 | 95,847 | 77,565 | 95,013 | 92,230 | 95,847 |
| Generated cancellations | 23,416 | 20,449 | 20,449 | 23,416 | 0 | 23,416 | 20,449 |
| Additional Webster entries | 172,056 | 169,071 | 169,091 | 139,871 | 171,567 | 167,662 | 169,299 |

- **Grammar** tries legal onset, vowel and coda splits with tone constraints,
  otherwise returning the raw keys. This restores many unfamiliar words but
  also reinserts cancelled keys. It would break `asstra` again.
- **Guarded** leaves ASCII renders untouched, including intentional cancels.
  It also leaves missing letters in genuine doubles. Only 20,027 English
  entries actually change with overrides off. Among these, guarded grammar
  gets 14,665 right versus 18,282 on the spelling branch.
- **Hybrid** is a prediction only. For five or more keys, try the guarded
  rule only if the branch and the unassisted render agree. This helps 208
  additional Webster entries, but has not been validated for running text,
  abbreviations, edits or alternate typing orders. Do not enable it based
  on these isolated-word counts.

English samples are unique lowercase ASCII entries, not frequency-weighted
prose. The extra list excludes entries in the first list. Both were used to
find examples, so neither is a blind evaluation. Cancellation samples double
one isolated tone key only when the unassisted pipeline collapses it both
immediately and at completion. The perfect guarded score in that row is by
construction. Some of those key sequences also spell legitimate doubles.

## Spelling-only changes

Adding 48 candidates directly to the main dictionary restored `passkey`
but broke `passt` and `passco` and could rewrite adjacent Vietnamese words.
Making every hit sticky also broke typing a new ending after Backspace.

Instead, 34 completed stems in `english_manual.rs` cover tone doubles and
non-adjacent `w` in compounds. A repair requires one missing key within the
stem and an otherwise identical ASCII spelling. It changes the visible
suffix, not the raw keystrokes, undo history, or sentence language. A suffix
is allowed. Partial matches are not: `passco` still gives `pasco`, while
`passcode` gets the second `s` when the word is complete. Backspace restores
the previous composition, not a permanently literal English prefix.

This deliberately leaves ambiguous readings such as `wrong` alone and does
not fix multiple losses in one word (for example `worrywart`). The existing
Vietnamese mismatches are not counted as successes.

## Verification

Run from the repository root. Omit the last argument on machines without
Webster, or supply a UTF-8 word list, one word per line.

```sh
rtk cargo build --release --locked --example audit_language --example audit_syllables
rtk proxy target/release/examples/audit_language /usr/share/dict/web2 > target/language.tsv
rtk proxy target/release/examples/audit_syllables target/vi-audit
rtk cargo test --workspace --release --locked
```

Webster SHA-256: `be41ad97963bf8dabedd5871d5d691596175269d540956b0f9965a885c2bbab9`.
To compare another revision with the same evaluator, build `audit_language`
against that revision's library. Compare TSV rows by group and keys, not just
the totals. The spelling branch gained 20 entries in each English list, lost
none and left all Vietnamese and cancellation rows unchanged. All 33 syllable
audit reports matched the baseline byte for byte, including the same 156
backspace mismatches in 187,394 trials.

Additional local differential checks compared edits, raw keys and output at
6,929,322 events across 554,613 traces (including generated VNI inputs).
Placing 45 spellings and variants on both sides of all 30,337 Telex pairs
left the adjacent output unchanged in 2,730,330 trials. The release library
also passed 3,600 FFI scenarios with case, boundary, correction and rewrite
settings. These are engine checks, not native desktop delivery tests.

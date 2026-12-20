# How UVie turns a key into an edit

Suppose the application already shows `chao`. The next Telex key, `f`,
changes the **third** letter. A function that returns one character per
keypress cannot describe that change. Returning the entire document would
require the engine to know where the caret is and what the application owns.

The `uvie` crate returns an edit relative to the end of the text it last
rendered. `feed_diff('f')` returns `(2, "ào")`. Keep `ch`, remove `ao`,
append `ào`. Whether that means sending keystrokes, replacing a range or
updating a preedit buffer depends on the client.

## Where the abstraction sits

`uvie-rs` is the repository. Its [Cargo workspace](../Cargo.toml) contains
two libraries with different contracts:

* **`uvie`** owns Vietnamese composition and the history needed to calculate
  edits. `UltraFastViEngine` takes characters and options. It has no concept
  of a window handle, keyboard hook or application ID.
* **[`uvie-host`](../crates/uvie-host/src/lib.rs)** owns the portable part of
  event handling. A `Dispatcher` owns an `EngineSession` and decides whether
  the original event should reach the application. The crate also provides
  macros, sentence state and per-app language memory. It is a workspace
  dependency, not part of the published `uvie` package.

```mermaid
flowchart TD
    W["Windows: WH_KEYBOARD_LL"] --> H
    L["Linux: evdev / uvie-inputd"] --> H
    P["IBus / Fcitx5"] --> D["uvie-linux: uvie_dispatch_*"]
    D --> H["uvie-host: Dispatcher"]
    H --> S["EngineSession"]
    S --> E["uvie: UltraFastViEngine"]
    M["macOS: Event Tap / InputMethodKit"] --> B["Swift EngineBridge"]
    B --> F["uvie_engine_* (C ABI)"]
    F --> E
```

Arrows show calls into the engine. On the way back, each adapter has to
deliver the edit to the same client that supplied the input.

| Adapter | What stays outside this workspace |
| --- | --- |
| [Windows](https://github.com/uvie-project/uvie-win/blob/v1.4.6/crates/uvie-win/src/app.rs) | Translate the keyboard layout, classify the foreground application, apply the plan via `SendInput` and handle blocked or partial delivery. |
| [Linux daemon](https://github.com/uvie-project/uvie-linux/blob/v1.3.6/crates/uvie-inputd/src/daemon.rs) | Map evdev key events, track focus where available and deliver the plan through the injector. |
| [IBus and Fcitx5](https://github.com/uvie-project/uvie-linux/blob/v1.3.6/crates/uvie-ffi/src/dispatch.rs) | Expose the dispatcher to C and C++ via `uvie_dispatch_*`. Apply edits to preedit, the text the framework still owns. Disable edits to committed text. |
| [macOS](https://github.com/uvie-project/uvie-mac/blob/v3.1.6/Sources/UVieMac/Core/EngineBridge.swift) | Swift runs its own event policy. The event tap and input source use the engine ABI directly. InputMethodKit has client selection and marked-text semantics that a keyboard hook does not. |

The `uvie-core` crates in the Windows and Linux repositories re-export
`uvie-host` and add platform settings. They do not contain a second set
of Vietnamese spelling rules.

## What a dispatcher returns

The adapter calls [`Dispatcher::handle`](../crates/uvie-host/src/dispatcher.rs)
with a [`KeyEvent`](../crates/uvie-host/src/keys.rs) and a `Context`. For
example, a Ctrl chord resets composition and passes through without feeding
the letter to the engine. An injected echo passes straight through. The
host reports focus and pointer changes so an edit cannot follow the caret
into another field.

For ordinary Vietnamese input, [`EngineSession::feed`](../crates/uvie-host/src/engine_session.rs)
calls `feed_diff` and copies its borrowed suffix into an owned string.
The dispatcher converts that result into an ordered `Vec<InputAction>`:

* `Consume(plan)`: apply the plan and suppress the original key. An empty
  plan is valid when the engine is waiting for another key.
* `Pass(plan)`: apply the plan **before** letting the original key through.
  A word ending can require a correction before the separator arrives.

Here is the trace for a fresh Telex session with Vietnamese enabled and
macros off. The last row is important: the host commits the word, records
the separator and lets the application insert exactly one space.

| Key | Engine call and result | Dispatcher result | Visible text |
| --- | --- | --- | --- |
| `c` | `feed_diff` → `(0, "c")` | `Consume([Text("c")])` | `c` |
| `h` | `feed_diff` → `(0, "h")` | `Consume([Text("h")])` | `ch` |
| `a` | `feed_diff` → `(0, "a")` | `Consume([Text("a")])` | `cha` |
| `o` | `feed_diff` → `(0, "o")` | `Consume([Text("o")])` | `chao` |
| `f` | `feed_diff` → `(2, "ào")` | `Consume([Backspace(2), Text("ào")])` | `chào` |
| Space | `commit_with_boundary_diff` → `(0, "")` | `Pass([])` | `chào ` |

An engine-only caller can instead use `feed_diff(' ')`: that shortcut
includes the space in the returned suffix and records it. Passing the same
space through a second time would duplicate it.

## Inside the engine

The composition step is a state transition: the same key can mean a tone
or a letter depending on the preceding input. For instance, Telex `bans`
produces `bán`, while `as` followed by another `s` cancels the accent and
shows `as`. The transition can change an earlier letter, defer a tone,
or leave the screen alone. Raw keys and displayed characters are not
interchangeable.

1. [Modes](modes.rs) select classification and tone tables for Telex,
   Simple Telex and VNI. [Composition](composing.rs) routes keys to vowel,
   consonant, [modifier](modifier/mod.rs) and [tone](tone_handler.rs)
   handlers. A standalone `w` gives `ư` in Telex but stays `w` in Simple
   Telex. Both support `uw`.
2. [The engine](engine.rs) keeps raw bytes and case separately from the
   [syllable buffer](syllable.rs). A `Syl` stores a base byte, display
   character, tone and flags. `F_CIRCUMFLEX` and `F_HORN` encode vowel
   changes; `F_HORN` also distinguishes `đ`. `F_CAPS`, `F_LITERAL` and
   `F_TONE_SET` preserve case, literal input and explicit tone state.
3. [Validation](validation.rs) partitions the syllable into onset, nucleus
   and coda. The partition cache is keyed by `SylBuf::version()`.
   [Rhyme tables](tables/nucleus.rs) constrain the vowel and final
   consonant together. Intermediate spellings need room to grow: in
   `viets`, the final `s` resolves `ie` to `iế` and the result is `viết`.
4. [The diff pipeline](diff/mod.rs) wraps the incremental
   [composition path](diff/core.rs) with boundary detection, English
   overrides, cancellation and sentence context. A vowel after a consonant
   can start a new syllable within a token. A split can re-render part of
   the input, so this path does not assume one keystroke per visible letter.
5. [`diff_into`](diff/utils.rs) compares the previous and next displays
   by Unicode scalar value (`char`). It skips their longest common prefix
   and replaces the remaining tail. This is a suffix edit, not a general
   shortest edit script. Counts are neither UTF-8 bytes nor UTF-16 offsets.
   The adapter must translate to its client's indexing scheme.

`feed()` is the older full-output API. Use the `Diffable` methods together
for an editing session so `prev_rendered` stays in sync with the client.

## Undo, commit and caret movement

[`DiffState`](diff/state.rs) keeps several views of the input. The active
raw buffer can shrink when a key cancels a previous change. The key log
supports replay, and `word_raw` tracks the typed token across syllable
splits. The distinction matters at Space: `asstra` displays `astra` and
committing it must not bring the cancelled `s` back. The boundary rules
also consider [English context](tables/english_context.rs), literal code
tokens and [syllable restoration](restore.rs).

* **Backspace during composition.** The engine normally restores a snapshot
  taken **before** the key and calculates the screen edit. If a split
  invalidated the snapshots, `backspace_diff()` can replay the remaining
  keys. Only the snapshot pop is constant time.
* **Returning to a word.** An eight-entry ring stores raw keys, rendered
  words and separator gaps. `caret_back` measures distance to the left of
  the newest committed word's end. Each earlier end adds the newer word's
  displayed length and the older word's following gap, not a fixed space.
* **Editing inside a word.** `edit_at_caret_diff` can decline an untracked
  position. On success it returns `(backspaces, forward_deletes, suffix)`.
  At `do|n`, Telex `s` yields `(2, 1, "dón")`. The dispatcher emits
  `ForwardDelete(1)` first, then `Backspace(2)`, then `Text("dón")`.
  The host re-anchors using `last_caret_back_after_edit()`.
* **Uncertain positions.** Reset the session when the caret can no longer
  be tracked. Clients that own only preedit set `edit_committed` to false.
  That also disables cross-word rewrites such as retroactive English
  restoration. A client must never erase a previous application's text.

## Storage and foreign callers

The root crate has no runtime crate dependencies. Its `no_std`-capable
composition code uses fixed-capacity [buffers](buffers.rs): `SylBuf` holds
24 entries, `OutBuffer` is `StackStr<128>` (bytes), and the diff snapshot
stack has 24 slots. When a token exceeds the raw word capacity, `feed_diff`
switches to literal passthrough. Losing the end of a long identifier would
be worse than stopping composition.

The same allocation claims do not extend to the whole application.
`uvie-host` owns strings and vectors. With `std`, the [C ABI](ffi.rs)
allocates an opaque `UvieEngine` containing a mutex. Pair `uvie_engine_new`
with `uvie_engine_free` after the last call. Set the method with
`uvie_engine_set_input_method`. The generated [header](../include/uvie.h)
describes the supported entry points.

`uvie_engine_feed`, `uvie_engine_backspace` and `uvie_engine_commit_with`
return a backspace count and write a NUL-terminated UTF-8 suffix into the
caller's buffer. `uvie_engine_edit_at` uses a different convention: zero
means no match, otherwise subtract one to get the backspace count. Its
forward-delete count has a separate output parameter.

## Reproducing the behavior

Run from the workspace root:

```sh
cargo test --test invariant_tests --test commit_ring_tests --test cancel_is_final_tests
cargo test -p uvie-host
cargo bench --bench perf
```

The [engine invariants](../tests/invariant_tests.rs) check the display
after each operation. [Dispatcher tests](../crates/uvie-host/src/tests.rs)
apply plans to an in-memory screen, including the `do|n` example.
Neither test exercises OS delivery. The [benchmarks](../benches/perf.rs)
measure the engine per sequence, not the time from a physical keypress
to the next frame.

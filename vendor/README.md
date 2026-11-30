# Vendored crates

## gpui-pre (0.3.12)

Copied from liane's `vendor/gpui-pre` (same version that gpui-kit 0.10 pins). The changes are marked
"liane patch" in the source:

- `text_system/line_wrapper.rs`: `LineWrapper::set_keep_all(true)` makes Hangul and CJK wrap only at
  spaces and punctuation (CSS `keep-all`), not between any two syllables.
- `text_system/line.rs`: `Clone` for a shaped line.

Charlotte turns keep-all on at startup (`main.rs`). Re-copy the crate when gpui-kit bumps its gpui-pre pin.

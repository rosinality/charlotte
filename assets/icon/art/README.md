# Icon art

Charlotte's app icon paintings, in the Korean ink-painting style (수묵화) of
its sibling apps lisette, Liane, Flora and artty: one full-bleed 1024 px
square of ink on true black. macOS applies the rounded shape. Each painting
was generated with Codex image generation from the `prompt.txt` beside it;
the style references were lisette's `plumkey/dark.png` and artty's
`prompt/dark.png`.

- `magpie-flight/`: the icon in use (named in `CURRENT`). A magpie (까치),
  the messenger bird of Korean painting, in flight with a pale golden plum
  blossom in its beak: Charlotte carries what you ask to your other apps and
  brings their answers back.

Candidates not kept (prompts only): a magpie perched on a plum branch
(`magpie-branch`), a fine silver diadem with one golden jewel (`diadem`) and
a diadem of flowering plum twigs (`diadem-blossom`).

The paintings are kept without the seal; `../add_seal.py` stamps the
vermilion seal 샬롯 at build time. `scripts/make-icon.sh` builds
assets/icon/{Assets.car,charlotte.icns,AppIcon_1024.png}, and
`scripts/bundle.sh` copies them into dist/Charlotte.app.

#!/usr/bin/env bash
# Build Charlotte's app icon from an ink painting (수묵화), as Flora, Liane and
# artty do (zettels procedures/macbook/macos-app-bundle.md):
#
#   assets/icon/art/ART/dark.png  full-bleed 1024 px painting on true black
#                                 (Codex image generation; prompt.txt beside it)
#   + the seal 샬롯 (add_seal.py), drawn in code so the Hangul is exact
#   assets/icon/AppIcon.icon   -> an Icon Composer icon with that one image for
#                                 every appearance (no glass, no specular;
#                                 macOS applies the shape)
#   actool (Xcode 26)          -> assets/icon/Assets.car and charlotte.icns (the
#                                 fallback for macOS < 26)
#
#   scripts/make-icon.sh --art NAME [--no-seal]
#
# The outputs are kept in the repo; scripts/bundle.sh only copies them.
# Needs Xcode 26 (actool), rsvg-convert (brew install librsvg) and uv.
set -euo pipefail
cd "$(dirname "$0")/.."
ICON="$(pwd -P)/assets/icon"  # absolute: actool resolves relative paths oddly
SEAL=1 ART=""
while [ $# -gt 0 ]; do
  case "$1" in
    --no-seal) SEAL=0 ;;
    --art) ART="${2:?--art needs a name}"; shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done
[ -n "$ART" ] || ART="$(cat "$ICON/art/CURRENT" 2>/dev/null || true)"
PAINTING="$ICON/art/$ART/dark.png"
[ -n "$ART" ] && [ -f "$PAINTING" ] || { echo "no painting at assets/icon/art/${ART:-?}/dark.png" >&2; exit 1; }
BUILD="$ICON/build"
rm -rf "$BUILD"; mkdir -p "$BUILD"

if [ "$SEAL" = 1 ]; then
  (cd "$ICON" && uv run --no-project --with pillow python add_seal.py "$PAINTING" "$BUILD/painting.png")
else
  cp "$PAINTING" "$BUILD/painting.png"
fi

rm -rf "$ICON/AppIcon.icon"
mkdir -p "$ICON/AppIcon.icon/Assets"
cp "$BUILD/painting.png" "$ICON/AppIcon.icon/Assets/painting.png"
cat > "$ICON/AppIcon.icon/icon.json" <<'JSON'
{
  "fill" : "automatic",
  "groups" : [
    {
      "layers" : [
        { "glass" : false, "image-name" : "painting.png", "name" : "painting" }
      ],
      "shadow" : { "kind" : "neutral", "opacity" : 0.5 },
      "specular" : false,
      "translucency" : { "enabled" : false, "value" : 0.5 }
    }
  ],
  "supported-platforms" : { "squares" : "shared" }
}
JSON
xcrun actool "$ICON/AppIcon.icon" --compile "$BUILD" --platform macosx \
  --minimum-deployment-target 11.0 --app-icon AppIcon \
  --output-partial-info-plist "$BUILD/partial.plist" \
  --output-format human-readable-text --errors --warnings \
  | grep -v -e '^$' -e 'compilation-results' -e "$BUILD" || true
# actool drops an image it does not understand without a word: check.
xcrun assetutil --info "$BUILD/Assets.car" | grep -q 'painting' \
  || { echo "painting missing from Assets.car" >&2; exit 1; }
cp "$BUILD/Assets.car" "$ICON/Assets.car"
cp "$BUILD/AppIcon.icns" "$ICON/charlotte.icns"
cp "$BUILD/painting.png" "$ICON/AppIcon_1024.png"
rm -rf "$BUILD"
echo "icon ($ART): assets/icon/{Assets.car,charlotte.icns,AppIcon_1024.png}"

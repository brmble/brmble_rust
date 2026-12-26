# Brmble design

Mockups for the Rust rebuild. Open `mockups/index.html` in a browser to compare them.

## Status

| Design | Status |
|---|---|
| 3. Letterbox | **Base for the first version of the rebuild** |
| 4. Console | Strong alternative, still open |
| 1. Switchboard | Kept for reference |
| 2. Roundtable | Kept for reference |
| 5. Tracks | Not preferred: the speaking timeline takes a lot of space for little value |

Letterbox is a starting point, not the final design. Changes and new directions are welcome.

## Working on a design

- To propose a variant, copy a mockup to a new numbered file (for example `06-<name>.html`), add it to `mockups/index.html`, and add a 1280x800 screenshot to `mockups/screenshots/`.
- Keep the same scenario (same people, channels and states) so designs stay comparable.
- Check it at 1280x800 and 960x600.
- The app will be native Rust, most likely with GPUI. The HTML is only for comparing designs, so avoid effects that are hard to rebuild natively, such as backdrop blur, blend modes, CSS filters and masks.
- Do not rely on colour alone to show speaking, muted and deafened.
- Keep the Brmble logo (`mockups/assets/brmble-logo.svg`) unchanged. It takes the theme's text colour.
- Only use fonts with an open licence, and keep the licence file next to the font.

# AetherInstall Design Direction

Reading this as: Native Linux desktop utility (GTK4 + Libadwaita) for Linux users and developers installing portable applications, in Aether's obsidian-and-lime precision hardware language, dial **ENERGY 2 / RHYTHM 2 / MOTION 1**.

## Brand Identity

AetherInstall belongs to the Aether ecosystem (`#0a0a0a` obsidian housing, `#27272a` zinc structural rim, `#c5f015` acid-lime accent). Removing the logo should still leave an unmistakably Aether desktop tool rather than a generic blue GTK/macOS clone.

## Palette (WCAG AA Verified)

- **Canvas background:** `#0d0d0f` (dark developer/system utility default, matched to the Aether squircle housing; R-21).
- **Elevated surface / cards / rows:** `#16161a` with `1px solid #27272a` rim.
- **Header surface:** `#121215` with `1px solid #242429` bottom border.
- **Primary text:** `#f4f4f6` on `#0d0d0f` / `#16161a` (contrast > 14:1).
- **Secondary text:** `#a6a6b0` on `#16161a` (contrast > 7.4:1).
- **Monospace path text:** `#9e9ea8` on `#16161a` (contrast > 6.7:1).
- **Single deliberate accent:** `#c5f015` (Aether acid-lime) with `#0a0a0a` ink (contrast 14.94:1), reserved strictly for primary CTA buttons, keyboard focus rings, and drag-and-drop active border.
- **Semantic status chips (functional only, never decorative):**
  - Update / info: `#7dd3fc` on `#162a38`
  - Installed / new: `#86efac` on `#152e20`
  - Downgrade / source: `#fde047` on `#332b14`
  - Error / security warning: `#fca5a5` on `#3a1a1d`
  - Neutral / same: `#d4d4dc` on `#25252b`

## Radius & Elevation Hierarchy (R-11, R-12)

- Window surfaces and cards sit flat on obsidian with 1px zinc framing (no heavy floating shadows).
- Radius varies by role instead of uniform pills:
  - Cards and app rows: `10px`
  - Buttons and text inputs: `8px`
  - Functional status tags: `6px`

## Typography (R-06)

- System sans-serif UI font (respects the user's desktop fontconfig) for native legibility.
- Monospace restricted strictly to filesystem paths, SHA-256 hashes, and CLI snippets.

## Dials

- **ENERGY 2 (Balanced):** Matte obsidian surfaces contrasted by one sharp acid-lime primary action per screen.
- **RHYTHM 2 (Consistent with clear focal break):** Calm compact header, high-focus primary view, structured detail block, right-aligned action bar.
- **MOTION 1 (Calm):** Subtle 120ms hover/focus transitions only; zero ambient pulses or looping animations.

# Lataris brand

**Lataris** (ticker **LTR**). Tagline: **Money that outlasts the machine.**

**The idea: the deposit room.** Every holder has a box that only their own key opens. Lataris is the wall,
and your wallet is your box. The identity is a private safe-deposit room: brushed steel planes, numbered
box doors with seams and round keyholes, engraved black lettering with tabular figures, and one red key
tag. The red is the only colour and marks the only thing to do next.

## The mark: the box door
A square steel plate with a keyhole cut through it. The keyhole's slot turns into an L.

| File (`logo/`) | Use |
|---|---|
| `lataris-mark.svg` | The mark in ink, on light grounds |
| `lataris-mark-reversed.svg` | The mark in light steel, on dark grounds |
| `lataris-mark-red.svg` | The mark in the key-tag red, used once on a surface and never beside a red action |
| `lataris-wordmark.svg`, `-reversed.svg` | LATARIS in Archivo Expanded capitals, 700, tracked 0.14 em, converted to outlines |
| `lataris-lockup.svg`, `-reversed.svg` | The mark, then the wordmark, with its caps centred on the plate. The header of every app |
| `lataris-app-icon.svg` | The light mark on a full-bleed ink tile (platforms round the corners) |
| `lataris-app-icon-steel.svg` | The ink mark on a steel tile |
| `favicon.svg` | The mark in ink, reversed to light steel when the browser's chrome is dark. Copied to every app's `public/` |

**Geometry.** The mark is drawn on a 24-unit grid as one even-odd path: the plate (1.5 to 22.5, with a
half-unit corner) and the keyhole as one contour (a bow of radius 3.6, then a slot and a foot, each 3
units). The plate's edges land on whole pixels at 16 and 32 px. `tools/make_marks.py` writes every file
here, the app favicons and the kit's `apps/ui-kit/src/marks.ts`, so the header always draws the same
geometry. Change the script, never the files. It needs fontTools for the wordmark's outlines.

**Use.** The clear space on every side is at least the slot's width × 2. The mark is never smaller than
16 px, and the lockup is never smaller than 20 px tall. Never recolour the mark outside ink, light steel and
the key-tag red. Never add a shadow, a bevel or a gradient to it, and never rotate it.

## Colour
Steel for everything, ink for words, and one red.

| Role | Steel (light) | Blackened steel (dark) |
|---|---|---|
| Wall (the ground) | `#D3D6D9` | `#17191C` |
| Raised plate, header rail | `#E3E5E7` | `#1F2226` |
| Name plate | `#ECEEEF` | `#2A2E33` |
| Recessed sheet (inputs, tables) | `#F1F2F3` | `#131518` |
| Seam | `#A3A8AD` | `#3A3F45` |
| Outline (inputs, controls) | `#6A6F75` | `#868C93` |
| Engraving ink | `#111315` | `#E6E8EA` |
| Secondary text | `#41454A` | `#A4A9AE` |
| Key tag (primary action) | `#C2261C`, white words | `#D6382D`, white words |
| Done · Waiting · Failed | `#1A5E3B` · `#7A4E00` · `#8F1D14` | `#6FCB97` · `#E0AE52` · `#F2958A` |

Contrast (WCAG 2.2, checked by `apps/ui-kit/src/tokens.test.ts` on every surface in both schemes):

| Pair | Light | Dark |
|---|---|---|
| Ink on the wall / on the sheet | 12.76 / 16.61 | 14.34 / 14.89 |
| Secondary text on the wall / on the name plate | 6.62 / 8.30 | 7.44 / 5.77 |
| White on the key tag (rest / hover) | 5.85 / 7.31 | 4.71 / 5.55 |
| Outline on the wall / on the sheet (3:1 needed) | 3.47 / 4.52 | 5.19 / 5.39 |
| Waiting (the weakest status) on the wall | 4.93 | 8.68 |

The red belongs to the primary action alone, one per view. It is never a status: the danger colour is a
darker rust, and a destructive button is outlined in ink with danger words. The network tag (Testnet,
Devnet, Regtest) is a small steel plate, never red.

## Type
- **Archivo** (Omnibus-Type, SIL Open Font License) is the one face for headings, interface and figures.
  Weights 400 to 800. Tabular figures wherever figures line up. Headings and labels on steel are engraved:
  ink with a 1 px highlight below in light, a shadow above in dark. Never on body copy or data.
- **Archivo Expanded** (the same face at 125 % width) in capitals with wide tracking is used only for the
  wordmark and for box numbers.
- **Martian Mono** (Evil Martians, SIL Open Font License) is used only for hashes, addresses and code.
- The fonts are subset WOFF2 files served from our own domain (`apps/ui-kit/src/fonts/`, with their
  licences and `SUBSETS.txt`). There are no font services.

## Details of the room
- **Plates.** A raised plate has a flat fill, a 1 px seam and a lit top edge. A recessed sheet has an
  inner shadow. The corner radius is 2 px. There are no drop shadows, except a popover's lift.
- **Name plate.** The key figure of a view (a balance, a block height, an amount due) sits on a lighter
  plate held by four small screws.
- **Box number.** An engraved serial ("01", "1027") is a panel's index. It is used for structure and never
  as decoration.
- **Key tag.** The primary button: red, an angled left end and a punched hole.
- **Grain.** A barely visible brushed grain appears on the header rail only.

## Voice
Plain, short and confident. Numbers over adjectives, and every claim linked to its source. Lataris speaks
only for itself: it is never described by comparison with another cryptocurrency. No hype, no price talk.
There are no internal ticket numbers and no command lines in everyday screens.

## Exports
`exports/` holds the favicons, the app icons and the link-preview card, rendered from `logo/` and
`tools/og-card.html` by `tools/export.sh`; the desktop app's icons in `apps/desktop/src-tauri/icons/` come
from the same run. The retired identity's images are removed.

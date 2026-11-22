# The web UI's style

rumu's web interface is a desk with a sheet of paper on it. The paper is
the conversation; the desk is the canvas it lies on. Everything in the
interface follows from that image: warm surfaces instead of white, one
coral accent that means "rumu is here", a quiet green for what runs on its
own, and motion that only happens where something actually happened.

This is the distillation of that style — the tokens, the shapes, the motion
and the voice — so a new screen can be written without reading all of
`web/app/assets/css/main.css` first.

---

## 1. Foundations

### Color

Every color is a CSS variable. There are no one-off colors in the
templates: a component that needs a color asks for a token by name
(`bg-surface`, `text-ink-2`, `text-pine`, `border-line`). Tailwind's own
palette is cleared (`--color-*: initial`), so a name that does not exist
cannot be used by accident.

The dark theme is not a second palette bolted on: the same names hold
different values, and the app resolves the user's choice (the system's, or
a fixed one) into `data-theme` on `<html>`. So a component never needs a
`dark:` variant, and the light and dark screens are guaranteed to carry the
same meaning.

| Token | Light | Dark | What it is |
| --- | --- | --- | --- |
| `--canvas` | `#fbf7f1` | `#1a1714` | the desk |
| `--surface` | `#ffffff` | `#23201c` | the paper |
| `--surface-2` | `#f5efe7` | `#2c2824` | sand: a raised area on the paper |
| `--line` | `#e9e0d4` | `#3b352f` | a hairline |
| `--line-soft` | `#f1eae0` | `#302b26` | a quieter hairline |
| `--ink` | `#2b2622` | `#ede6dd` | the text |
| `--ink-2` | `#6b625a` | `#b5aa9e` | secondary text |
| `--ink-3` | `#8a8076` | `#887d72` | hints, labels, disabled |
| `--brand` | `#f26b4f` | `#f47c61` | coral: rumu's presence |
| `--brand-strong` | `#c4482b` | `#f79b85` | coral for text and links on light surfaces |
| `--brand-soft` | `#fde8e1` | `#3d261f` | coral tints |
| `--on-brand` | `#ffffff` | `#2a140e` | text on a coral fill |
| `--pine` | `#2f5d50` | `#8dbfa8` | the quiet secondary: what runs on its own |
| `--memory` | `#7a5cc7` | `#a88bf0` | memory, cards, recall |
| `--tool` | `#4f6f8f` | `#8eaacb` | tool calls and their output |
| `--danger` | `#be3144` | `#ef6f7a` | errors, blocked, destructive |
| `--agent` | `#0c7f84` | `#5cc8ce` | a sub-agent, the side's questions |
| `--warn` | `#a8670f` | `#e2a64b` | a live thing gone quiet |
| `--scrim` | `rgb(43 38 34 / 12%)` | `rgb(0 0 0 / 55%)` | the dimming layer behind overlays |

Each semantic color has a `-soft` twin (`--pine-soft`, `--tool-soft`, …):
the tint used for a chip's fill or a diff's background. Tints are mixed
with transparency (`color-mix(in srgb, var(--tone) 10%, transparent)`) so
a chip reads the same on the desk and on the paper.

The desk also has two textures: a fine paper grain (`--grain`, an SVG
noise tile) and a warm light from the top-left corner (`--lamp`, a radial
gradient in the brand color at 6–7%). They are the only decoration on the
page, and they are what makes the interface feel like paper rather than a
dashboard.

**The rules**

- Coral is rumu: the wordmark's dot, a running turn's head, the caret, the
  live states. It is not a decoration and it is not a button color (see
  buttons, below).
- Ink is the primary button. Solid color on a button is reserved for
  danger.
- `--warn` is a live thing that has gone quiet (a call silent too long) —
  not a warning about the user.
- Never mix a semantic color with another: a tool row is tool-blue, a
  memory card is memory-violet, and the accent is never used for state.

### Type

Three families, each with a job:

- **Red Hat Text** — the interface and body text (`--font-sans`).
- **Literata** — knowledge: card titles, headings inside a card, paths and
  inline references (`--font-card`).
- **JetBrains Mono** — code, tool I/O, counts, anything that must line up
  (`--font-mono`).

The scale is small and closed:

| Token | Size / line height | Used for |
| --- | --- | --- |
| `--text-micro` | 11.5 / 1.45 | field labels, hints, stamps |
| `--text-meta` | 12.5 / 1.5 | chips, metadata, row sublabels |
| `--text-secondary` | 13.5 / 1.55 | the interface default (body, rows, buttons) |
| `--text-message` | 15 / 1.65 | what the user reads: messages, markdown |
| `--text-title` | 17 / 1.35 | section and card titles |
| `--text-display` | 22 / 1.2 | a page's headline |
| `--text-hero` | 44 / 1 | the one display size (the welcome) |

CJK falls back to the system han faces (PingFang SC, HarmonyOS Sans SC,
Source Han Sans SC, Noto Sans CJK SC, Microsoft YaHei).

Markdown (`.md`) is the reading surface: `--text-message` size and
leading, `0.85em` between blocks, headings at `1.35 / 1.2 / 1.08 / 1em`
of that size, `1.4em` list indentation. It never uses the interface's own
sizes — the conversation is read, not operated.

### Shape and depth

One radius family: `--radius-xs` 4px (inline marks), `--radius-control`
8px (buttons, inputs), `--radius-card` 14px (cards, panels), `--radius-sheet`
20px (the conversation's sheet, the settings dialog).

Three shadows, warm-tinted in light and neutral in dark: `--shadow-soft`
(a hairline lift), `--shadow-card` (a panel on the desk), `--shadow-pop`
(a thing that floats: a menu, a drawer, the composer when it is engaged).

### Measure and rhythm

The conversation's column is `--col-max: clamp(760px, 56vw, 960px)` — a
sheet that grows with the window so a wide display does not leave the
paper mostly blank, stopping where a 15px line gets too long to track. The
desk's sheets share a 16px gutter on every side.

---

## 2. The desk and the paper

The layout is a grid of sheets on a desk (`web/app/app.vue`):

- **lg and up** — the sidebar is a card at the left (280px), the chat is
  the sheet in the middle, and a third column opens for an artifact, a
  sub-agent's transcript or a background task's output. The third column is
  always there, at `0fr` while nothing is open in it, so the column eases
  open and shut instead of snapping.
- **below lg** — the conversation *is* the page: the sheet meets every
  edge, square corners, no edge line, no shadow. The sidebar becomes a
  drawer over it.

Inside a sheet, the paper is the scroll area; the header and the composer
are pinned to its ends, and the scroll fades out under them (`.scroll-fade`)
instead of a hard rule.

Narrow panels (the settings panes, the side panel) are sized by their
content and switch to a two-column layout by **container query**
(`@2xl`, 42rem), not by the viewport — a pane on a wide screen is wide
even when the window is not.

---

## 3. The parts

### Buttons

`.btn` is the shape: a control-radius rectangle, a hairline border, the
paper surface, `--text-secondary` at weight 600, a soft shadow.

- `.btn-primary` — **ink**, not coral. A solid brand fill would shout on
  every screen; a solid ink fill is a firm, quiet "this is the action".
  Disabled, it steps back to a tint instead of a dim slab.
- `.btn-danger` — the only solid red on screen, and only in the confirm
  step of a destructive action.
- `.icon-btn` — a 24px ghost button with no border; its icon inherits
  `--ink-3` and darkens on hover. Dense rows use `size-5`/`size-6`, touch
  contexts `size-8`.

Pressing scales the button to `0.96` (`scale`, not `transform`, so it
composes with a rotation).

### Inputs

Fields are shaped like the buttons (control radius, hairline border, the
paper surface) and the same size, so a form's fields line up. Focus lifts
the border to coral with a 3px coral-tinted halo. Placeholders are
`--ink-3`.

A checkbox is a 16px square with a drawn check; checked it is ink, not
coral — like a primary button, the state is firm rather than loud.

### Chips and tones

A chip is the one pill: a tinted background (`--tone` at 10%), a tinted
border (24%), and text mixed 72% toward ink so it reads on any surface.
The tone comes from a class (`.tone-brand`, `.tone-memory`, `.tone-tool`,
`.tone-danger`, `.tone-agent`, `.tone-neutral`), which sets `--tone` and
lets the chip tint itself.

### Cards and panels

`.card-entry` is a quiet surface: a hairline, a 12px radius, the paper. A
panel (`.panel-head`, `.panel-row`) is the same idea in a list — a header
row, then rows that open.

### The composer

The composer is a sheet of paper lying on the chat's paper: a hairline, a
card shadow, `cursor: text`. Writing in it lifts it further (the edge
firms toward ink, the shadow deepens). It has **no coral ring** — the brand
stays on the caret and the send button.

The composer holds the writing, the attachments above it, and a footer
with the model picker, the context meter, the attach key and the send key.
The send key is a solid coral button once there is something to send; with
nothing written it stays a plain, legible key on sand.

### The conversation

- A user message is a right-aligned coral-tinted bubble at most ~70% of the
  column, its width fitting the content; the actions (edit, copy,
  regenerate, fork, rewind) sit under it and appear on hover.
- An assistant turn is plain left-aligned text at the column's full width,
  headed by the cat.
- The work between two pieces of answer text — the recalled cards, the
  thinking, the tool calls — is one **activity run**: open while it is the
  turn's frontier, folded to one quiet line ("Worked for 3m 12s · 27 calls
  · 1 error") once the model moves on. What the run changed stands outside
  the fold, as an edit card.
- An edited file is an **edit card**: the path, the `+N −M` counts, how
  many places it touched — and under it the diff, clipped when long.
- The **thread** (the root → head path drawn as a pinned rail beside the
  timeline) is the conversation's minimap. It shows only while it means
  something: while rumu works, while you scroll, while you point at it.

### Icons

Material Design Icons, **outline** weight, addressed by the app's own
semantic names (`image`, `attach`, `document`, `brain`, `agent`, `mcp`,
`deck`, `switch`, …) — not by their MDI names. Sizes are 11–16px (12 is
the most common), 18 for the mascot's marks, and the cat itself is drawn.

The svg sits on the baseline of an inline block that inherits the
surrounding font and line height, so beside text it centres on that
font's cap height without per-site nudging; an icon-only container sets
`line-height: 0` to centre it on its own box.

---

## 4. Motion

Short, soft, and only where something actually happened.

Two easings: `--ease-soft` (`cubic-bezier(0.22, 1, 0.36, 1)`) — settling
without overshoot — and `--ease-spring` (`cubic-bezier(0.34, 1.56, 0.64,
1)`), a small friendly bounce, for the few things that should feel alive
(the send button, a recalled card).

The vocabulary (`main.css`, "motion vocabulary"):

| Class | Used for |
| --- | --- |
| `enter-rise` | a new entry in the timeline |
| `enter-fade` | a new step inside a turn |
| `enter-send` | your own message |
| `enter-slide` | a new tool row |
| `enter-pop` | a context pill |
| `enter-recall` | a recalled memory (its underlines draw after it) |
| `enter-stamp` | the "blocked" verdict |
| `reveal` | disclosed detail |
| `view-in` | a session switch |
| `cascade` | a panel's contents, one after another |
| `stagger` | a grid's items (`--i` is the item's index) |
| `dot-live` | a dot breathing its halo (coral; pine when something runs on its own) |

**The rules**

- An entrance runs **once**. `v-enter` (lib/motion.ts) adds the class to
  elements that mount into the *live* timeline, so history that renders all
  at once stays still; the class is removed when the animation ends, so a
  later animation on the same element cannot replay it.
- A loop is reserved for the mascot waiting on or working a turn, and for
  the live dot — and it stops when the turn does.
- Staggering is capped (`min(var(--i), 10)`), so a long list does not trail.
- Under `prefers-reduced-motion: reduce` every animation and transition
  collapses to its end state, and the JS-driven smooth scrolls (which
  bypass `scroll-behavior`) collapse too.

---

## 5. Voice

The interface speaks quietly, in short declaratives, without exclamation
marks. It says what happened and offers the next step; it does not
celebrate or apologise.

- Buttons are verbs: "Send", "Stop", "Copy", "Remove attachment".
- Empty states name what is missing and how to get it ("No providers yet.
  {link} first.").
- Errors keep the server's wording when it is the clearest one.
- Numbers are counts, not adjectives ("27 calls · 1 error").
- The Chinese catalog mirrors the English one key for key; **English is the
  schema** (`web/app/i18n/types.d.ts`), so a mistyped key is a compile
  error, and every key added to English must be added to Chinese.

---

## 6. Writing a component

- **The header comment.** Every component file opens with a prose comment:
  what it is, where it sits, what the reader is meant to understand. It is
  written for the next person, not for the linter — see
  `web/app/components/chat/Composer.vue` for the register.
- **Utilities in the template, shared classes for patterns.** A shape that
  repeats gets a class in `main.css` (`.btn`, `.chip`, `.icon-btn`,
  `.field-label`); a one-off stays a utility in the template.
- **No one-off values.** No raw colors, no arbitrary pixel sizes for
  things the tokens already name.
- **The prose is the documentation.** Comments explain *why* a thing looks
  or behaves the way it does; they do not narrate the markup.
- **Accessibility**: a visible focus ring (coral, 2px, offset 2), `aria`
  attributes on anything with a role, `title` and `aria-label` on icon-only
  controls, and no information carried by color alone (the diff's `+N` is
  green *and* signed, the live dot has a label).

### A checklist for a screen

- [ ] It uses tokens only; no `dark:` variants; no raw colors.
- [ ] It reads on the desk and on the paper (tints are mixed with
      transparency).
- [ ] Its type sizes come from the scale; the reading parts are
      `--text-message`.
- [ ] It moves only where something happened, and only once.
- [ ] It works with reduced motion on, and at 320px wide.
- [ ] It has a `title`/`aria-label` for every icon-only control.
- [ ] Its strings are in both catalogs.

---

## See also

- `web/app/assets/css/main.css` — the tokens and the shared classes, with
  the reasoning in the comments.
- `web/app/lib/motion.ts` — the entrance rules.
- `web/app/i18n/index.ts` — the catalogs and the typed `t()`.
- [docs/projects.md](projects.md), [docs/decks.md](decks.md) — the ideas
  behind what the screens show.

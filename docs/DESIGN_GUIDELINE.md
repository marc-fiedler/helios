# Design Guideline — Helios's instantiation

The full methodology (component source, layout, typography, colour usage, buttons, tables, forms,
dialogs, motion, toasts, charts) is the snakeNet.org **Frontend Design Guideline** on Gravity:

- Article **"Frontend Design Guideline"**, id `1d562fcc-e3e0-44f8-950e-27ac1352aef3` (version 8 at the
  time of writing). Load it through the `gravity` MCP server (`get_article`).

That article is canonical. This file records only **Helios's values** for the slots the guideline
leaves open, the same way Singularity's and Nebula's `docs/DESIGN_GUIDELINE.md` do.

> **Status: PROVISIONAL.** The palette below is a proposal and needs explicit confirmation before it
> is treated as final (guideline rule: design changes need user confirmation).

## 1. Where the palette comes from

| App | Character | Key hues |
|---|---|---|
| Gravity | deep space, cool | blue `#3b82f6`, violet `#5b3fc9`, teal `#1dd1a1` on `#07050f` |
| Singularity | accretion disk | violet `#9b6dff`, amber `#ffa63d`, cyan `#4fd8ff` on `#05060d` |
| **Helios** | a star: photosphere, prominences, solar wind against the same deep space | gold, orange, periwinkle |

Helios takes the **warm** side of Singularity (its amber flare) and makes it the dominant hue — a sun
is the brightest thing in its sky — and keeps a **cool** counter-hue that sits exactly between
Gravity's blue and Singularity's violet, so the three apps read as one family. The background stays
the shared near-black, nudged a little warmer.

## 2. Concrete choices

| Slot | Choice |
|---|---|
| Component source | shadcn-vue vendored in `web/src/components/ui/*` (start from Singularity's set: button, card, badge, separator, tooltip; add table, dialog, alert-dialog, input, textarea, select, switch, checkbox, tabs, skeleton, dropdown-menu, sonner as pages need them) |
| Icons | Phosphor (`@phosphor-icons/vue`), always `weight="bold"` |
| Font | Raleway via `@fontsource/raleway` 300–700, body weight 300, no CDN |
| Theme | one fixed dark theme (`<html class="dark">`), all colours via `web/src/style.css` `:root` |
| Radius | flat 6px (`--radius: 0.375rem`, all derived radius tokens equal) |
| Navigation | right-hand collapsible rail (logo toggles labels), tiny history router in `App.vue`, `src/nav.js` as single source for labels + icons, blur-fade page transition |
| Page width | `max-w-6xl` (Dashboard, Providers, Traces), `max-w-4xl` (Orchestrator — a form page) via `PageContainer.vue` |
| Page header | `PageHeader.vue` (icon, title, subtitle, back button, `#secondary`/`#primary` slots), `Breadcrumbs.vue` in `App.vue` |
| Borders | retinted towards the primary (guideline §5.1 refinement) **with** the `@layer base { * { border-color: var(--border); } }` rule present |

## 3. Colour tokens — "Photosphere" (provisional)

```css
:root {
  --background: #08060d;                 /* shared deep space, slightly warmer */
  --foreground: #ffffff;                 /* guideline §1.3.1: brightest white */
  --card: rgba(22, 15, 30, 0.55);
  --card-foreground: var(--foreground);
  --popover: rgba(18, 13, 26, 0.92);
  --popover-foreground: var(--foreground);

  --primary: #ffc247;                    /* Photosphere Gold — dominant interactive colour */
  --primary-foreground: #1f1300;
  --secondary: rgba(255, 255, 255, 0.06);
  --secondary-foreground: var(--foreground);
  --muted: rgba(255, 255, 255, 0.05);
  --muted-foreground: #a8a1b8;
  --accent: rgba(255, 194, 71, 0.14);    /* translucent gold: hover/selected/active nav */
  --accent-foreground: #ffe2a8;

  /* Brand-only gradient/ambient stops */
  --flare: #ff7a33;                      /* Prominence Orange — 2nd stop of every button gradient */
  --flare-foreground: #1f1300;
  --halo: #8b93ff;                       /* Solar-Wind Periwinkle — cool counter-hue (Gravity blue × Singularity violet) */
  --halo-foreground: #0a0b26;

  /* Universal state colours — never brand-tinted */
  --destructive: #f43f5e;
  --destructive-text: #fb7185;           /* lighter alias for red-as-text (guideline §5.2) */
  --success: #22c55e;
  --warning: #fbbf24;
  --info: #38bdf8;

  --border: color-mix(in srgb, var(--primary) 14%, transparent);
  --input: color-mix(in srgb, var(--primary) 18%, transparent);
  --ring: rgba(255, 194, 71, 0.55);
  --radius: 0.375rem;
}
```

Measured contrast (WCAG 2.x) on `--background` unless noted:

| Pair | Ratio |
|---|---|
| foreground | 20.2 |
| muted-foreground (on card: 7.7) | 8.1 |
| primary as text | 12.5 |
| primary-foreground on primary / on flare (gradient ends) | 11.3 / 7.0 |
| flare as text · halo as text | 7.8 · 7.4 |
| destructive as text (on card: 5.2) · destructive-text | 5.5 · 7.5 |

**Warning vs. primary:** `--warning` (`#fbbf24`) and `--primary` (`#ffc247`) are both yellows. Keep
them apart by **form**, not only hue: warning is always a flat amber outline/text with the warning
icon (`PhWarning`), primary is always the gold→orange **gradient**. Never render a flat gold
button — that is what would make them collide. If the review finds them still too close, shift
`--primary` towards `#ffb02e` rather than recolouring the universal warning.

## 4. Buttons (guideline §5.1 recipe with Helios stops)

| Variant | Treatment |
|---|---|
| `default` | `linear-gradient(135deg, var(--primary), var(--flare))`, text `--primary-foreground`, glow `0 0 20px -6px var(--flare)`, glow brightens on hover |
| `outline` | gradient **border** `linear-gradient(135deg, var(--halo), var(--primary), var(--flare))` via the padding-box/border-box double background |
| `secondary` | the same three stops as a low-opacity wash (`color-mix(… 14%)`) |
| `ghost` | that wash on hover/focus/expanded only |
| `destructive` | red text (`--destructive-text`) + red outline, transparent fill (guideline §5.2) |
| `warning`, `link` | flat, semantic |

## 5. Ambient background

Three fixed radial gradients in `body` (guideline §1.6), very low opacity:

- top-right: `--primary` at 10 % — the sun just out of frame;
- right edge, lower: `--flare` at 6 % — a prominence;
- bottom-left: `--halo` at 7 % — the cool solar wind / the rest of the snakeNet sky.

## 6. Charts

Hand-rolled SVG per guideline §11 (Singularity's `components/dashboard` charts are the starting
point). One series per chart; series colours resolved from tokens at runtime with
`getComputedStyle`:

| Series | Token |
|---|---|
| requests / runs | `--primary` |
| tokens | `--flare` |
| tokens per second | `--halo` |
| errors / failed | `--destructive` |
| success share | `--success` |

The Traces waterfall colours bars by purpose: plan `--halo`, ack + synthesis `--primary`, workers
`--flare`, tool calls `--accent-foreground`, failures `--destructive`.

## 7. Navigation and icons (`src/nav.js`)

| Page | Icon | Container |
|---|---|---|
| Dashboard | `PhGauge` | `max-w-6xl` |
| Providers | `PhPlugs` | `max-w-6xl` |
| Provider detail | `PhPlugs` (back button → Providers) | `max-w-6xl` |
| Orchestrator | `PhSunHorizon` | `max-w-4xl`, sticky context island (Save / Discard) |
| Traces | `PhPath` | `max-w-6xl` |
| Run trace | `PhPath` (back button → Traces) | `max-w-6xl` |
| API docs (external link to `/swagger-ui`) | `PhBookOpen` | — |

Provider cards on the Providers page use the guideline's identity/accent card pattern (§16):
hue = hash(provider id) over `[--primary, --flare, --halo]`, plus a kind badge.

## 8. Logo and the admin-token screen

- Logo (`web/public/favicon.svg`, also the rail toggle): a gold disc with a soft orange corona and a
  single periwinkle orbit arc. Hardcoded hex values are allowed in the asset (escape hatch, like
  Singularity's accretion-disk logo).
- When `HELIOS_ADMIN_TOKEN` is set, the SPA shows the guideline's swappable login sub-theme
  (§12): a slowly breathing corona behind a centred `Card` with one token `Input`. The scene lives
  only in `LoginView.vue`, is deterministic, `aria-hidden`, `pointer-events: none`, and freezes under
  `prefers-reduced-motion: reduce`.

## 9. Escape hatches

- `web/public/favicon.svg` — asset, hardcoded colours.
- `LoginView.vue` scene — guideline §12.
- The server-rendered placeholder page shown when the SPA is not built (inline styles).

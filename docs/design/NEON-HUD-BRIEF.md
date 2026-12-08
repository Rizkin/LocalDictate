# LocalDictate visual brief: "Neon tactical HUD"

Source: the user's styling prompt (2026-12-08). This file is the reference for the HUD and Settings restyle.
Scope for this pass: **visual only**. No new features (no sounds, onboarding, mobile layout or new screens).

## Art direction
Bright cyberpunk-style productivity, clean first and cyberpunk second. A precision instrument built by a pirate
broadcast studio: premium, energetic, slightly dangerous, readable all day, cheap to render. Must not look like a
game HUD pasted onto a productivity app. Everything original: no game/film/brand names, logos or assets.

## Color tokens (dark only)
Surfaces: `--bg-void #07070B` (app background, text on yellow), `--bg-base #0C0D13` (main content),
`--bg-panel #12141D`, `--bg-raised #191C27` (raised/hover), `--line #2A2E3D` (1px borders/dividers).
Text: `--text #F4F6FA`, `--text-2 #A7AFC2`, `--text-muted #7E869A`, `--text-disabled #474D5C`.
Signals:
- `--yellow #FCEE0A` brand/primary: idle/ready, main CTA, selected mode, key emphasis. About 10% of a screen.
- `--cyan #00F0FF` live/system: listening, waveform, processing, links, toggles, focus rings.
- `--red #FF2A4D` recording, errors, destructive actions, permission problems.
- `--green #8CFF5A` confirmed success and connectivity only.
- `--orange #FF8A3D` warnings/degraded only.
- `--magenta #FF3CAC` glitch offsets only.

Rules: neon covers at most 10-15% of a screen. A component uses at most two neon colors (a transient glitch offset
doesn't count). Text on yellow is always `--bg-void`. Body text is off-white, no glow. Every colored state also has a
text label or icon. Glow is `0 0 12px` at 35% accent alpha, max one glow per component.

## Typography (bundled; injected at the `/*LD_FONTS*/` marker)
- Display/section headers: `Chakra Petch` 600, UPPERCASE, letter-spacing 0.08-0.12em, four words or fewer.
- Body, UI text, longer titles: `Inter` 400/500, sentence case, line-height 1.5.
- Data, timers, timestamps, shortcuts, metadata labels: `JetBrains Mono` 400, `font-variant-numeric: tabular-nums`;
  labels UPPERCASE with 0.08em letter-spacing.
- Scale: 11 / 13 / 15 / 20 / 28px; body 15px. Max three weights per screen. Never paragraphs in mono.
- Neon-colored text is never smaller than 14px. Smaller metadata uses `--text-2`, with a neon marker if it needs state color.

## Shape, surfaces, layout
- No rounded corners. Panels, cards, buttons use chamfered corners via `clip-path` (8-12px cut, one corner or two
  opposing corners). Inputs and status chips get a 2px radius max. The record button is the only round element.
- Panels: `--bg-panel` at 92% opacity with 1px `--line` border. Only the floating overlay gets backdrop blur.
  Active panels: 1px yellow or cyan border plus 12px L-shaped corner brackets top-left and bottom-right.
  Brackets also frame the waveform, the active transcript segment and modal headers.
- Section headers: Chakra Petch uppercase with a small yellow square bullet and a thin `--line` rule to the panel edge.
- One or two micro-details per screen (CSS/SVG only): tick-mark ruler, a serial tag like `SYS//04`, a 2px segmented
  bar, or data readouts (input source, latency, word count, model name).
- Background: flat `--bg-void`; optional faint dot matrix (never behind body text) and a fixed scanline overlay at 3%
  opacity with a 2px period. All removed by Reduce effects / `prefers-reduced-motion`.
- 8px spacing grid. Desktop: 72px left nav rail (icon + tiny mono label; active = yellow vertical bar + off-white
  icon; inactive icons muted gray, never neon), central workspace.

## Components
- Primary button: yellow fill, `--bg-void` text, uppercase mono label, chamfered. Hover brightness +8%. Press
  `translateY(1px)` and slightly darker. Focus-visible: 2px cyan outline, 2px offset. Disabled: `--bg-raised`, disabled text, no glow.
- Secondary button: transparent, 1px `--line` border, off-white text. Hover: cyan border plus 6% cyan tint.
- Toggle: small chamfered track. On = cyan fill with dark knob; off = `--bg-raised`. ON/OFF also shown as text.
- Input/select: `--bg-raised` fill, 2px `--line` bottom border that turns yellow on focus, cyan caret.
- Hotkey keycaps: mono text, 1px border, 2px yellow bottom border.
- Mode cards: clipped top-right corner; mode name in Inter; shortcut as keycap; one-line description; badge.
  Active: yellow left edge plus mono "ACTIVE" tag.
- Transcript/history: off-white body on `--bg-base`; timestamps in cyan mono at 14px+; metadata out of reading path.
- Toasts (if any): sharp panel, 1px border, colored left stripe plus text label (INFO/SUCCESS/WARNING/ERROR).

## Floating overlay (signature component)
Chamfered horizontal bar at the bottom-center. Mode chip with mono label left, waveform center, record/stop button
and mono timer (`00:07.2`) right.
- Idle "READY": dark panel, dim yellow corner brackets, near-flat cyan baseline, yellow record button.
- Recording "LIVE": cyan bars driven by mic level, red dot pulsing at 1s, button becomes red stop, timer runs.
  Yellow leaves the component (two-neon rule).
- Processing "TRANSCRIBING": bars collapse to one cyan line; a 2px highlight sweeps left to right in a loop.
- Success "INSERTED"/"COPIED": 150ms green border flash and green check, then fade out.
- Error "SIGNAL LOST": red border, one 2-frame horizontal glitch, plain-language reason.
- Waveform: 24-48 bars on canvas, smoothed, rAF capped at 30fps, paused when hidden. Text status always present.
  Reduced motion: static level meter.

## Motion
Animate only transform and opacity. Max two elements animating at once. Only loops: recording pulse and processing
sweep, stopped when their state ends. Timing: micro 120ms, standard 200ms, panel enter 260ms; easing
`cubic-bezier(0.2, 0.8, 0.2, 1)`. Glitch: only on state changes, once, <=120ms, 2-3 keyframes shifting text +-2px
with 1-2px cyan/magenta text-shadow; display text and overlay labels only. Reduced motion / Reduce effects: remove
glitch, sweep, typing, pulse and waveform motion; plain opacity fades.

## Performance and accessibility
No WebGL, video, images or canvas particles; canvas only for the waveform. `box-shadow` blur <= 12px.
`backdrop-filter` on the overlay only. Body text contrast >= 7:1, everything else WCAG AA. Never color alone for
state. Visible focus everywhere. Label icon-only buttons. Respect `prefers-reduced-motion` and `prefers-contrast`.

## Prohibited
Purple-blue SaaS gradients, glassmorphism beyond the overlay, rounded 24px cards with soft shadows, constant or
looping glitch, neon paragraphs, fake code rain, skull/robot/samurai iconography, game-style health bars,
heavy 3D chrome, sound on click/hover, any trademarked name or asset.

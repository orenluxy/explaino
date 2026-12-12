# Design token names (fixed by T0; G1 implements the values)

Names only. UI tasks code against these names from day one. G1 (`ui/theme/**`) owns values and may add
tokens, but never renames or removes one listed here without the architect.

All tokens are CSS custom properties on `:root`. Theme switch: `<html data-theme="light|dark">`.
"System" = no `data-theme` attribute; `prefers-color-scheme` decides. Glass fallback: class `no-glass`
on `<html>` (PLAN 20.3).

## Colour
- `--color-surface`, `--color-surface-raised`
- `--color-text`, `--color-text-muted`
- `--color-accent`, `--color-accent-text`
- `--color-border`
- `--color-danger`, `--color-warning`, `--color-ok`

## Glass
- `--glass-fill` (translucent surface fill)
- `--glass-blur` (backdrop-filter radius; one blur layer per surface)
- `--glass-highlight` (1px inner border and top specular)
- `--glass-shadow`
- `--glass-fill-solid` (fallback fill used under `no-glass`)

## Shape and spacing
- `--radius-sm`, `--radius-md`, `--radius-lg`
- `--space-1`, `--space-2`, `--space-3`, `--space-4`, `--space-5`, `--space-6` (scale, 4 px base)

## Type
- `--font-sans` (stack must include a Hebrew-capable face, for example Segoe UI, Arial, sans-serif)
- `--font-mono`
- `--font-size-sm`, `--font-size-md`, `--font-size-lg`
- `--line-height`

## Rules
- Text sits on a surface with contrast >= 4.5:1 over white, black and a busy image (G1 contrast test).
- No inline styles in HTML. Setting `element.style.x` from script is allowed (CSSOM); `setAttribute("style")` is not.

## Added by G1 (new names; none of the above renamed)
- `--glass-fill-reduced` (fill used when `data-glass="reduced"`), `--glass-specular` (top specular colour), `--glass-noise`, `--glass-noise-opacity`
- `--focus-ring` (outline width)
- Switches on `<html>`: `data-theme="light|dark"` (absent = system), `data-glass="reduced|off"` (absent = full), class `no-glass`, `dir`/`lang` via `applyDir`.
- Classes: `.glass` (the one blur surface), `.glass-card`, `.glass-button` (+ `--primary`, `--danger`), `.glass-input`, `.chip` (+ `--active`), `.strip` (+ `--warning|danger|ok`), `.text-muted`.
- Logic in `ui/theme/theme.ts`: `applyAppearance`, `applyGlass`, `applyNoGlass`, `applyDir`. Contrast gate: `node ui/theme/test/contrast.mjs`.

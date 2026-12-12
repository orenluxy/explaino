# Where the product name appears (for N1 `apply-brand.mjs`)

Source of truth: `brand/brand.json`. Product name is decided: EXPLAINO / אקספליינו (display_he).
`scripts/check-all.sh` fails if the name appears anywhere outside the list below.

| File | Key | Current value | Note |
|---|---|---|---|
| `brand/brand.json` | all keys | see file | source of truth |
| `src-tauri/tauri.conf.json` | `productName` | EXPLAINO | placeholder; N1 rewrites |
| `src-tauri/tauri.conf.json` | `identifier` | app.explaino.desktop | placeholder; final reverse-domain waits for the domain (D9) |
| `src-tauri/tauri.conf.json` | `bundle.copyright`, `bundle.shortDescription` | from brand.json | written by apply-brand |
| `ui/shared/brand.generated.json` | name, display_he, descriptions | generated | UI tasks read the display name here; their strings files are NOT rewritten |
| `brand/templates/*.tmpl` -> `brand/generated/*` | `{{brand.key}}` / `{{brand.key\|xml}}` | example only | NSIS/MSIX templates (I1, St1) go here |
| `scripts/apply-brand.mjs` | schema + renderer | - | `--check` (CI, in check-all.sh) / `--write`; schema documented at the top of the script |
| `docs/BRAND-STRINGS.md` | this file | - | allowed to name the product |
| `README.md`, `LICENSE` | prose | - | public repo front page and license; allowed to name the product |
| `scripts/check-all.sh` | allow-list test | - | contains the search pattern |

Not yet existing (later tasks add rows here): NSIS installer names (I1), MSIX manifest (St1), site strings (W-lane), UI strings files.
Window titles in `tauri.conf.json` are empty on purpose.

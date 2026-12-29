section: Fixed
* Define `--nx-accent-glow` on `sharbh.dev`. The shared `pn-web` `:target` flash animation reads `var(--nx-accent-glow)`, but the `srx` to `nx` token alias block in `tokens.css` mapped `--nx-accent-soft` and not the glow token, so in-page anchor jumps drew no highlight ring. It now aliases `--srx-accent-glow`.

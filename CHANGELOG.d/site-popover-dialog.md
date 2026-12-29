section: Fixed
* Give the `sharbh.dev` Appearance and Cedar proof popovers an accessible name. The Appearance popover set `aria-label` on a plain `<div>`, which ARIA ignores without a role, and the Cedar proof popover had no name. Both now use `role="dialog"` with an `aria-label`.

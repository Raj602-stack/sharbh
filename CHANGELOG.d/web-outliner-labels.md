section: Fixed
* Give the `srx-web` outliner and workspace search form fields an accessible name. 27 text inputs, selects, and the page Markdown textarea had only a placeholder or no label, so screen readers announced them as "edit text" or "combo box". Each field now has an `aria-label`. The settings form already wraps its fields in `<label>` and is unchanged.

section: Fixed
* Stop Vim `d$` and `c$` in `srx-editor` from deleting the line break. The `$` motion was inclusive, but `line_end_char` already returns the newline index, so the operator range also removed the newline and joined two lines. `d$` now matches `D`.

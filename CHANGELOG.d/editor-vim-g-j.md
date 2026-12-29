section: Fixed
* Fix three Vim line motions in `srx-editor`. `G` and `j` counted the empty text after a final newline as an extra line, so they moved the caret past the last real line. `1G` used the same branch as a bare `G` and jumped to the last line instead of line 1. A count past the end now clamps to the last line.

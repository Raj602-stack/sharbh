section: Fixed
* Make the `srx-tui` undo toast hints name commands that exist. The diff-review toast and the PTC rollback toast said "press u to restore", but no key handler restores either one. The hints now say `/diff-undo` and `/ptc undo`, the commands that restore them.

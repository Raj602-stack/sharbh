section: Fixed
* Run duplicate line for `Ctrl+Shift+D` in the `srx-tui` editor pane. Terminals that report `Ctrl+Shift+D` as a lowercase `d` with `SHIFT` matched the `Ctrl+D` add-next-occurrence arm first. That arm now requires no `SHIFT`, like the `Ctrl+A`, `Ctrl+X`, and `Ctrl+V` arms.

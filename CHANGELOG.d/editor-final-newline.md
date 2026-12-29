section: Fixed
* Fix `build_ensure_final_newline_edit` in `srx-editor` for buffers that end in a multi-byte character such as `é`, CJK text, or an emoji. It sliced the last byte, which split the UTF-8 sequence and returned `InvalidBoundary`. It now slices the last character.

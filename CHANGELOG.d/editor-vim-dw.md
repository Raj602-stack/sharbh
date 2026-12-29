section: Fixed
* Make Vim `dw` and `cw` on the last word of a buffer without a final newline delete the whole word in `srx-editor`. `move_word_forward` clamped its result to the last character, which the operator used as an exclusive end, so `dw` on `bar` in `"foo bar"` left `"foo r"`. Plain `w` still stops on the last character.

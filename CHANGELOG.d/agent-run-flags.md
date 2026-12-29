section: Fixed
* Reject unknown or misspelled flags in `srx-agent run`. The command parsed only known flag names and ignored everything else, so `--max-turn 3` (for `--max-turns`) ran with the default of 8 turns. It now fails with `unknown flag`, like `compaction-budget`, `mode-check`, `soak`, and `hyperplan`. Flag values that start with `--`, such as a `--prompt` text, are still accepted.

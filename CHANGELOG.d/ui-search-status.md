section: Fixed
* Fix the `srx-ui` workspace search status line. It reported `workspace_search_stats.files_scanned` as the number of files with matches, so two matches in one file of a 300-file repository showed "Found 2 matches in 300 files". It now counts distinct files with a match and uses singular forms ("1 match", "1 file").

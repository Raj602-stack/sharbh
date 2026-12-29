section: Fixed
* Reject impossible dates in `cargo xtask release prepare --date`. `is_valid_iso_date` checked only the `YYYY-MM-DD` shape, so `2026-13-45` and `2026-02-30` passed and were written into the `CHANGELOG.md` release heading. It now checks the month range and the day range for that month, including leap years.

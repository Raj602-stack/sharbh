section: Fixed
* Reject impossible calendar dates in `srx-index` query date filters. `parse_iso_date_days` accepted any day from 1 to 31, so `2024-02-31` resolved to 2024-03-02 and `2023-02-29` to 2023-03-01. It now checks the real month length, including leap years.

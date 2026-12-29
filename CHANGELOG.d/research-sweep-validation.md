section: Fixed
* Validate `srx-research record-sweep` windows. `Catalog::record_sweep` accepted any text for `--from` and `--to` (including `foo` and `2026-02-30`), accepted `--from` after `--to`, and accepted counts above `i64::MAX`, which `to_json` stored as negative numbers that load back as 0. It now requires real `YYYY-MM-DD` dates in order and counts that fit the catalog.

section: Fixed
* Reject out-of-range `--limit` values in `srx audit tail`. `AuditStore::recent_events` clamps the limit to `1..=256`, so `--limit 0` printed one event and `--limit 1000` silently printed at most 256. `srx audit tail` now fails with a message naming `--limit`, like `srx audit export` does for `--limit 0`.

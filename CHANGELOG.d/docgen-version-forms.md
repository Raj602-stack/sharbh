section: Fixed
* Stop `srx-docgen check` from reporting `CRATE_VERSION_DRIFT` for valid Cargo syntax. A crate with `version = { workspace = true }` or a version line with a trailing comment (`version = "0.0.1" # note`) was compared as raw text and failed. The check now reads the quoted value and treats an inline `{ workspace = true }` table as inherited.

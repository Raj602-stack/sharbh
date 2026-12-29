section: Fixed
* Reject SemVer leading zeros in the `srx-docgen check` `VERSION` validator. It accepted `0.01.0`, `01.0.0`, and `0.1.0-alpha.01`, while `cargo xtask version check` and every `read_version` caller reject them, so the two tools disagreed on the same `VERSION` file.

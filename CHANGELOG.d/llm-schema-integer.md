section: Fixed
* Accept zero-fraction numbers such as `1.0` and `2e3` for `"type":"integer"` in the `srx-llm` JSON Schema grammar check. JSON Schema defines an integer as any number with a zero fractional part, but the check accepted only values that `serde_json` stored as `i64` or `u64`.

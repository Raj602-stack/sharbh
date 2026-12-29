section: Fixed
* Keep SARIF findings in different files when they share `partialFingerprints` in `srx-verify`. `canonical_fingerprint` hashed the artifact URI only when a result had no `partialFingerprints`. CodeQL-style `primaryLocationLineHash` values hash the line text, not the path, so the same flagged line in two files collapsed into one finding and the second was counted as a duplicate.

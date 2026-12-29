section: Fixed
* Strip inline YAML comments after a plain value that contains a quote character in `srx-track` and `srx-research`. `strip_inline_comment` treated any `'` or `"` as the start of a quoted string, so `title: Don't panic # note` kept `# note` in the value. Quotes now open a quoted scalar only at the start of a token.

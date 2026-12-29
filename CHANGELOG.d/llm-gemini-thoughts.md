section: Fixed
* Count Gemini reasoning tokens as output tokens in `srx-llm`. The Gemini stream and non-stream parsers read only `candidatesTokenCount` and ignored `thoughtsTokenCount`, so cost estimates and spend leases left out all thinking tokens.

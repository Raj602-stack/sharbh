section: Fixed
* Let a local `srx-llm` token quota recover when its window ends. `record_local_usage_at` set `quota_reset_at_ns` but not `reset_tokens_at_ns`, and `expire_windows` clears `remaining_tokens` only when `reset_tokens_at_ns` passes. A key that used up its local budget stayed in `Fallback` forever. Local usage now sets the token reset to the window end.

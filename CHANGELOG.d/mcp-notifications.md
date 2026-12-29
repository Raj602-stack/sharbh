section: Fixed
* Stop the inbound MCP servers from replying to notifications. `srx mcp serve`, its PTC server, and `srx-mcp app-control` skipped only `notifications/initialized`. Other notifications such as `notifications/cancelled` got an error frame with `id: 0`, which JSON-RPC 2.0 forbids and which a client can match to its own request `0`. The servers now skip every `notifications/*` method.

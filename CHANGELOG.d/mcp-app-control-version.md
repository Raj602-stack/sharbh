section: Fixed
* Negotiate the MCP `protocolVersion` in `srx-mcp app-control`. `initialize` always answered `2025-11-25`, even when the client asked for a supported older revision such as `2025-06-18`. It now echoes a supported requested version and offers the latest otherwise, like `srx mcp serve`.

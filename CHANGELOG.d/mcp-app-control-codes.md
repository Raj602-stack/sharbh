section: Fixed
* Return the correct JSON-RPC error codes from `srx-mcp app-control`. A request for a method the server does not model, such as `resources/list`, returned `-32600` (Invalid Request) instead of `-32601` (Method not found). A request with `jsonrpc` other than `2.0` returned `-32602` (Invalid params) instead of `-32600`.

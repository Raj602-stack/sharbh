section: Fixed
* Return the correct JSON-RPC 2.0 responses from the `srx acp` server. Valid JSON that is not a request, such as `{"jsonrpc":"2.0","id":1}` or `[]`, returned `-32700` Parse error instead of `-32600` Invalid Request. An unknown notification (no `id`) got a `-32601` reply with a null `id`, but a server must not reply to a notification.

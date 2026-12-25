---
"workers-rs": minor
---

`Router` now sets the `Allow` header on its 405 Method Not Allowed responses, listing the methods registered for the requested path, for example `Allow: HEAD, GET, OPTIONS`.

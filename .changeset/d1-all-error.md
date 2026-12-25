---
"workers-rs": patch
---

`D1PreparedStatement::all` now returns a failed query as `Error::D1`, like `run`, `first`, `raw` and the other D1 methods. Before, its error came back as `Error::UnknownJsError`, so it could not be matched as `Error::D1`. The docs for `run` and for awaiting a statement no longer say they return only metadata: like `all`, they return the result rows and metadata.

---
"workers-rs": patch
---

A request or response header with a non-ASCII value, such as a `Cookie` with `lang=Português`, no longer fails or panics when it is converted between `Headers` and `http::HeaderMap`. http 1.6 refuses non-ASCII in `HeaderValue::from_str`, so header values are now built from their bytes, and a `HeaderMap` value becomes a JS string from its UTF-8 bytes instead of from `HeaderValue::to_str`, which accepts only visible ASCII.

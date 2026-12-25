---
"workers-rs": minor
---

Add `worker::Method::Query` for HTTP QUERY (RFC 10008), preserving the method on incoming and outgoing requests instead of interpreting it as GET, with `Router::query` and `Router::query_async` to route it. A QUERY request to a route registered only with `Router::get` now gets a 405 where it previously ran the GET handler, and `Router::on` and `Method::all()` now include QUERY. Downstream exhaustive matches on `Method` must handle the new variant.

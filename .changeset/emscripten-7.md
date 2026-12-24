---
"workers-rs": patch
---

`--emscripten` builds now install a pinned build of Emscripten's main branch (3619a4ccc0ca, after 7.0.5), whose epoll readiness listeners Tokio's hosted event loop waits on. Listener callbacks are delivered within the request that made a socket ready, so concurrent inbound connections are each served in their own request. The build also has Emscripten's promise hostname lookup, which Tokio's name resolution on this target builds on.

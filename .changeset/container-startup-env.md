---
"workers-rs": patch
---

`Container::start` now passes its `ContainerStartupOptions` as a plain object, with `env` as an object of variables. Before, `env` reached the runtime as a JavaScript `Map`, which it reads no variables from, so the container started without them.

# Emscripten TCP example

> **Experimental Preview**

```sh
git clone --recurse-submodules https://github.com/cloudflare/workers-rs
cd workers-rs/examples/emscripten-tcp
npx wrangler dev
```

Raw TCP from a Worker with `tokio::net`, which Tokio supports on Emscripten
from 1.55. Connecting to a hostname also needs a Tokio patch, see below.
Building on the [emscripten-tokio example](../emscripten-tokio), the Worker
connects to port 80 of a host, sends an HTTP `HEAD` request and returns the
reply.

```sh
npx wrangler dev
curl 'http://localhost:8787/?host=example.com'
```

`TcpStream::connect((host, 80))`, `write_all` and `read_to_string` are the
ordinary Tokio API, under a `tokio::time::timeout`. The socket is backed by
the Workers `connect()` API through Emscripten's `-sNODERAWSOCKETS`, and
readiness flows through the same event loop that drives the handler.

Connecting to an IP address works on Tokio 1.55 as released. A hostname has to
be resolved without blocking, which released Tokio cannot do on this target
yet: its lookup fails with `EAI_AGAIN`. So `Cargo.toml` patches Tokio to the
`1.55.0-cf.emscripten` tag of `guybedford/tokio`, which is Tokio 1.55.0 plus
[tokio#8920](https://github.com/tokio-rs/tokio/pull/8920). With it Tokio's
`ToSocketAddrs` resolves the name through Emscripten's promise lookup
([emscripten#27881](https://github.com/emscripten-core/emscripten/pull/27881)).
A Worker that only connects to addresses does not need the patch.

## What's Next

See the [emscripten-incoming-tcp](../emscripten-incoming-tcp/README.md) example for using a native `accept` to receive a TCP connection.

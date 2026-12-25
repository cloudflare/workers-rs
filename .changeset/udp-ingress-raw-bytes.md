---
"workers-rs": patch
---

UDP sockets now read and write datagrams as raw bytes, following the runtime, which no longer wraps them in a `Datagram` and enables UDP ingress with the `udp_ingress` compatibility flag instead of `experimental`. The `UdpSocket` API is unchanged. `worker-sys` no longer has the `Datagram` type.

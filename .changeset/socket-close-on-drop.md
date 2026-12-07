---
"workers-rs": patch
---

Dropping a `Socket` or `UdpSocket` now closes it. Before, a dropped socket stayed open until the request ended, and a read still pending on it never settled, keeping the task that polled it alive. `start_tls` doesn't close the socket it upgrades.

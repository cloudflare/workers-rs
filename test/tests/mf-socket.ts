import { Miniflare } from "miniflare";
import { createServer } from "net";
import { manifest } from "./manifest";

export const server = createServer(function (socket) {
    socket.on('data', function (data) {
        socket.write(data, (err) => {
            console.error(err);
        });
    });
}).listen(8080);

let closedConnections = 0;
let onClosed: (() => void) | undefined;

export const closeTracker = createServer(function (socket) {
    let queried = false;
    socket.on('data', function (data) {
        if (data.toString() !== "?") return;
        queried = true;
        const reply = () => socket.end(String(closedConnections));
        if (closedConnections > 0) reply();
        else onClosed = reply;
    });
    socket.on('close', function () {
        if (queried) return;
        closedConnections++;
        onClosed?.();
    });
    socket.on('error', function () {});
}).listen(8081);

export const mf = new Miniflare({
  workers: [{
    config: {
      name: "socket-test",
      compatibilityDate: "2024-12-05",
      manifest,
      triggers: [{ type: "connect", protocol: "tcp", port: 0 }],
    },
  }],
});

export const mfUrl = await mf.ready;

export const mfExperimental = new Miniflare({
  workers: [{
    config: {
      name: "socket-test-experimental",
      compatibilityDate: "2024-12-05",
      compatibilityFlags: ["experimental"],
      manifest,
      triggers: [
        { type: "connect", protocol: "tcp", port: 0 },
        { type: "connect", protocol: "udp", port: 0 },
      ],
    },
  }],
});

await mfExperimental.ready;

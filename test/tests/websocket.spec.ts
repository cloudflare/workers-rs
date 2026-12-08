import { describe, expect, test } from "vitest";
import { MessageEvent } from "miniflare";
import { mf, mfUrl } from "./mf";

describe("websocket", () => {
  test("to echo", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}websocket`, {
      headers: {
        upgrade: "websocket",
      },
    });
    expect(resp.webSocket).not.toBeNull();

    const socket = resp.webSocket!;
    socket.accept();

    let cnt = 0;
    socket.addEventListener("message", function (_event: MessageEvent) {
      cnt++;
    });
    let calledClose = false;
    socket.addEventListener("close", function (_event: CloseEvent) {
      calledClose = true;
    });

    socket.send("Hello, world!");

    await new Promise((resolve) => setTimeout(resolve, 500));

    expect(cnt).toBe(1);
    socket.close();

    await new Promise(resolve => setTimeout(resolve, 1000));
    expect(calledClose).toBe(true);
  });

  // Sends one binary frame and resolves with the worker's reply.
  async function roundTrip(path: string, payload: Uint8Array) {
    const resp = await mf.dispatchFetch(`${mfUrl}${path}`, {
      headers: { upgrade: "websocket" },
    });
    expect(resp.webSocket).not.toBeNull();
    const socket = resp.webSocket!;
    socket.accept();

    const reply = new Promise<unknown>((resolve) => {
      socket.addEventListener("message", (event: MessageEvent) => resolve(event.data), {
        once: true,
      });
    });
    socket.send(payload);
    const data = await reply;
    socket.close();

    if (typeof data === "string") return data;
    if (data instanceof Blob) return new Uint8Array(await data.arrayBuffer());
    return new Uint8Array(data as ArrayBuffer);
  }

  test("binary message reaches bytes() as an ArrayBuffer", async () => {
    const payload = new Uint8Array([0, 1, 2, 253, 254, 255]);
    expect(await roundTrip("websocket/binary", payload)).toEqual(payload);
  });

  test("bytes() is None for a Blob message", async () => {
    expect(await roundTrip("websocket/blob", new Uint8Array([1, 2, 3]))).toBe("none");
  });
});

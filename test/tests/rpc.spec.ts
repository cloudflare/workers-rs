import { describe, test, expect } from "vitest";
import { mf, mfUrl } from "./mf";

describe("rpc and entrypoint", () => {
  test("RpcStub, RpcPromise pipelining, and #[worker::entrypoint]", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}rpc/test`);
    expect(resp.status).toBe(200);
    expect(await resp.text()).toBe("rpc-ok");
  });

  test("worker::js unwind-safe closure and future_to_promise helpers", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}rpc/js-helpers`);
    expect(resp.status).toBe(200);
    expect(await resp.text()).toBe("js-helpers-ok");
  });

  test("panic catching in worker::js helpers and #[worker::entrypoint]", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}rpc/panic-catching`);
    expect(resp.status).toBe(200);
    const body = await resp.text();
    expect(["panic-unwind-ok", "panic-abort"]).toContain(body);
  });
});

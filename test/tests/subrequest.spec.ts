import { describe, test, expect } from "vitest";
import { mf, mfUrl } from "./mf";

describe("subrequest", () => {
  test("request init fetch", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}request-init-fetch`);
    expect(resp.status).toBe(200);
  });

  test("fused fetch, request meta, json, and response helpers", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}fused-ffi`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-meta-check": "hello:world",
      },
      body: JSON.stringify({ msg: "ping" }),
    });
    expect(resp.status).toBe(201);
    expect(resp.headers.get("content-type")).toBe("text/plain");
    expect(resp.headers.get("x-fused-out")).toBe("a:b");
    expect(resp.headers.get("x-multi")).toBe("1, 2");
    expect(await resp.text()).toBe("fused-ok");
  });

  test("cancelled fetch", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}cancelled-fetch`);
    expect(await resp.text()).toContain("AbortError");
  });

  test("fetch timeout", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}fetch-timeout`);
    expect(await resp.text()).toBe("Cancelled");
  });

  test.skip("request init fetch post", async () => {
    const resp = await mf.dispatchFetch(
      `${mfUrl}request-init-fetch-post`
    );
    expect(await resp.json()).toMatchObject({
      url: "https://httpbin.org/post",
    });
  });
});

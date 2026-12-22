import { describe, test, expect, vi } from "vitest";
import { mf, mfUrl } from "./mf";

const strategy = await mf.dispatchFetch(`${mfUrl}panic-strategy`);
const unwind = (await strategy.text()) === "unwind";

async function count(id: string): Promise<number> {
  const resp = await mf.dispatchFetch(`${mfUrl}durable/${id}`);
  return parseInt((await resp.text()).match(/unstored_count: (\d+)/)![1]);
}

describe.runIf(unwind)("panic=unwind", () => {
  test("a panic fails its request and keeps the instance", async () => {
    const id = `UNWIND_${Date.now()}_${Math.random()}`;
    const before = await count(id);

    for (let i = 0; i < 3; i++) {
      const resp = await mf.dispatchFetch(`${mfUrl}test-panic`);
      expect(resp.status).toBe(500);
      const text = await resp.text();
      expect(text).toContain("PanicError:");
      expect(text).toContain("Intentional panic");
    }

    expect(await count(id)).toBe(before + 1);
  });

  test("a panic leaves concurrent requests alone", async () => {
    const [panic, ...others] = await Promise.all([
      mf.dispatchFetch(`${mfUrl}test-panic`),
      mf.dispatchFetch(`${mfUrl}durable/hello`),
      mf.dispatchFetch(`${mfUrl}durable/hello`),
    ]);
    expect(panic.status).toBe(500);
    expect(await panic.text()).toContain("PanicError:");
    for (const resp of others) expect(resp.status).toBe(200);
  });

  test("a JS exception unwinds without aborting", async () => {
    const before = await count("COUNTER");

    const resp = await mf.dispatchFetch(`${mfUrl}test-js-error`);
    expect(resp.status).toBe(500);
    expect(await resp.text()).toContain("Workers runtime canceled");

    expect(await count("COUNTER")).toBe(before + 1);
  });
});

// A panic, or a JS exception through an import without `catch`, aborts only
// with panic=abort.
const aborts = [
  "test-abort",
  "test-oom",
  ...(unwind ? [] : ["test-panic", "test-js-error"]),
];

// Locally workerd ends its process on abortIsolate() and Miniflare starts
// another, so a dropped connection followed by a new instance shows that it
// was reached.
describe("abort", () => {
  test.each(aborts)(
    "%s condemns the isolate",
    async (path) => {
      await count("COUNTER");
      expect(await count("COUNTER")).toBeGreaterThan(1);

      await expect(mf.dispatchFetch(`${mfUrl}${path}`)).rejects.toThrow();

      // Connections are refused until the new process is up.
      const after = await vi.waitFor(() => count("COUNTER"), {
        timeout: 30_000,
        interval: 100,
      });
      expect(after).toBe(1);
    },
    60_000,
  );
});

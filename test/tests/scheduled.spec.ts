import { describe, test, expect } from "vitest";
import { mf } from "./mf";

describe("scheduled", () => {
  test("a run that returns Ok succeeds", async () => {
    const worker = await mf.getWorker("test");
    const result = await worker.scheduled({ cron: "* * * * *" });
    expect(result.outcome).toBe("ok");
  });

  test("a run that returns Err is recorded as failed", async () => {
    const worker = await mf.getWorker("test");
    const result = await worker.scheduled({ cron: "0 0 1 1 *" });
    expect(result.outcome).toBe("exception");
  });
});

import { describe, test, expect } from "vitest";
import { mf, mfUrl } from "./mf";

// Tracing is not enabled on the test worker, so spans are not recorded. Nesting is still
// observable: the active span is compared by identity with the span that should be active.

describe("custom spans", () => {
  test("sync spans nest, return their values, and restore the enclosing span", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}tracing/spans`);
    expect(resp.status).toBe(200);
    expect(await resp.json()).toEqual({
      value: 42,
      calls: 1,
      outer_active: true,
      inner_active: true,
      manual_active_before: false,
      manual_active_in_scope: true,
      root_restored: true,
    });
  });

  test("async spans stay active across awaits", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}tracing/async-spans`);
    expect(resp.status).toBe(200);
    expect(await resp.json()).toEqual({
      before: true,
      after: true,
      nested: true,
      value: 8,
      root_restored: true,
    });
  });

  test("concurrent spans each see their own span on every poll", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}tracing/concurrent-spans`);
    expect(resp.status).toBe(200);
    expect(await resp.json()).toEqual({
      a: Array(4).fill(true),
      b: Array(4).fill(true),
    });
  });

  test("a span used from another request is ignored instead of throwing", async () => {
    const stash = await mf.dispatchFetch(`${mfUrl}tracing/stash-span`);
    expect(stash.status).toBe(200);
    await stash.text();
    const resp = await mf.dispatchFetch(`${mfUrl}tracing/foreign-span`);
    expect(resp.status).toBe(200);
    expect(await resp.json()).toEqual({ value: 42, traced: false });
  });

  test("the tracing layer gives each tracing span its own workers span", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}tracing/layer`);
    expect(resp.status).toBe(200);
    expect(await resp.json()).toEqual({
      outer: true,
      inner_differs: true,
      inner_stable: true,
      inner_active: true,
      inner_scoped: true,
      none: true,
      none_scoped: true,
      outside: true,
      root_restored: true,
    });
  });

  test("the tracing layer's settings and #[instrument(err, ret)] work together", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}tracing/layer-settings`);
    expect(resp.status).toBe(200);
    expect(await resp.json()).toEqual({
      ok: true,
      err: true,
      debug: true,
      root_restored: true,
    });
  });

  test("a tracing span nests under the active span when it is inside its tracing parent's", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}tracing/layer-parents`);
    expect(resp.status).toBe(200);
    expect(await resp.json()).toEqual({
      db_in_handler: true,
      helper_in_db: true,
      plain_db_outside: true,
      plain_helper_in_plain: true,
      plain_helper_not_in_db: true,
      handler_in_root: true,
      root_restored: true,
    });
  });

  test("instrument_workers keeps each future's workers span active across awaits", async () => {
    const resp = await mf.dispatchFetch(`${mfUrl}tracing/async-layer`);
    expect(resp.status).toBe(200);
    expect(await resp.json()).toEqual({
      a: Array(3).fill(true),
      b: Array(3).fill(true),
      plain_finds_span_root_active: true,
      root_restored: true,
    });
  });

  test("a handler woken by another request completes", async () => {
    const parked = mf.dispatchFetch(`${mfUrl}tracing/park`);
    let wake;
    do {
      wake = await mf.dispatchFetch(`${mfUrl}tracing/wake-parked`);
      await wake.text();
    } while (wake.status === 404);
    expect(wake.status).toBe(200);
    const resp = await parked;
    expect(resp.status).toBe(200);
    await resp.text();
  });
});

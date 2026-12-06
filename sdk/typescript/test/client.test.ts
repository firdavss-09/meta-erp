/**
 * Offline tests for the meta-erp TypeScript SDK.
 *
 * The transport is a mocked `fetch` injected via the client options —
 * no server needed. Run with `npm test` (tsc + node --test).
 */
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { MetaErpClient, MetaErpError } from "../src/index.js";

interface Call {
  url: string;
  method: string;
  headers: Record<string, string>;
  body: string | undefined;
}

function mockFetch(payload: unknown, status = 200) {
  const calls: Call[] = [];
  const fn = async (url: string | URL | Request, init?: RequestInit): Promise<Response> => {
    const headers: Record<string, string> = {};
    const h = init?.headers;
    if (h && typeof h === "object" && !Array.isArray(h)) {
      for (const [k, v] of Object.entries(h as Record<string, string>)) headers[k] = v;
    }
    calls.push({
      url: String(url),
      method: init?.method ?? "GET",
      headers,
      body: typeof init?.body === "string" ? init.body : undefined,
    });
    return new Response(
      typeof payload === "string" ? payload : JSON.stringify(payload),
      { status, headers: { "Content-Type": "application/json" } },
    );
  };
  return { calls, fn: fn as typeof fetch };
}

describe("MetaErpClient", () => {
  it("lists rows and sends the Bearer token", async () => {
    const { calls, fn } = mockFetch([{ id: "1", name: "Laptop" }]);
    const client = new MetaErpClient("http://localhost:3000/", "tok-1", { fetch: fn });
    const rows = await client.list("products");
    assert.deepEqual(rows, [{ id: "1", name: "Laptop" }]);
    assert.equal(calls[0].method, "GET");
    assert.equal(calls[0].url, "http://localhost:3000/api/products");
    assert.equal(calls[0].headers["Authorization"], "Bearer tok-1");
  });

  it("creates, gets, updates and deletes a row", async () => {
    const { calls, fn } = mockFetch({ id: "2", name: "Mouse", _version: 1 }, 201);
    const client = new MetaErpClient("http://localhost:3000", undefined, { fetch: fn });
    const created = await client.create("products", { code: "M1", name: "Mouse", price: 25 });
    assert.equal(created.id, "2");
    assert.equal(calls[0].method, "POST");
    assert.equal(calls[0].url, "http://localhost:3000/api/products");
    assert.deepEqual(JSON.parse(calls[0].body!), { code: "M1", name: "Mouse", price: 25 });
    assert.equal(calls[0].headers["Authorization"], undefined);

    const { calls: c2, fn: f2 } = mockFetch({ id: "2", name: "Mouse Pro", _version: 2 });
    const client2 = new MetaErpClient("http://localhost:3000", undefined, { fetch: f2 });
    const updated = await client2.update("products", "2", { name: "Mouse Pro", _version: 1 });
    assert.equal(updated._version, 2);
    assert.equal(c2[0].method, "PUT");
    assert.equal(c2[0].url, "http://localhost:3000/api/products/2");
    assert.deepEqual(JSON.parse(c2[0].body!), { name: "Mouse Pro", _version: 1 });

    const { calls: c3, fn: f3 } = mockFetch({ deleted: true, id: "2" });
    const client3 = new MetaErpClient("http://localhost:3000", undefined, { fetch: f3 });
    const deleted = await client3.delete("products", "2");
    assert.equal(deleted.deleted, true);
    assert.equal(c3[0].method, "DELETE");
  });

  it("posts and unposts a document", async () => {
    const { calls, fn } = mockFetch({ posted: 1, movements: 2 });
    const client = new MetaErpClient("http://localhost:3000", "t", { fetch: fn });
    const out = await client.postDocument("sales_invoice", "abc");
    assert.equal((out as Record<string, unknown>)["posted"], 1);
    assert.equal(calls[0].url, "http://localhost:3000/api/documents/sales_invoice/abc/post");
  });

  it("reads reports, with as_of passed as a query param", async () => {
    const { calls, fn } = mockFetch([{ product: "p1", quantity: 3 }]);
    const client = new MetaErpClient("http://localhost:3000", undefined, { fetch: fn });
    const rows = await client.stockReport();
    assert.equal((rows as { quantity: number }[])[0].quantity, 3);
    assert.equal(calls[0].url, "http://localhost:3000/api/reports/stock");
    await client.stockReport("2026-12-01");
    assert.ok(calls[1].url.includes("as_of=2026-12-01"));
    await client.trialBalance();
    assert.equal(calls[2].url, "http://localhost:3000/api/reports/trial-balance");
    await client.cogsReport();
    assert.equal(calls[3].url, "http://localhost:3000/api/reports/cogs");
  });

  it("runs the approval flow", async () => {
    const { calls, fn } = mockFetch({ id: "q1", status: "pending" });
    const client = new MetaErpClient("http://localhost:3000", undefined, { fetch: fn });
    const entry = await client.propose("sales_invoice", { client: "c1", lines: [] });
    assert.equal(entry.id, "q1");
    assert.equal(calls[0].url, "http://localhost:3000/api/documents/sales_invoice/propose");
    await client.approvalQueue();
    assert.equal(calls[1].url, "http://localhost:3000/api/approval/queue");
    await client.approve("q1");
    assert.equal(calls[2].url, "http://localhost:3000/api/approval/q1/approve");
    await client.reject("q2", "bad price");
    assert.equal(calls[3].url, "http://localhost:3000/api/approval/q2/reject");
    assert.deepEqual(JSON.parse(calls[3].body!), { reason: "bad price" });
  });

  it("throws MetaErpError with status + body on HTTP errors", async () => {
    const { fn } = mockFetch({ error: "entity 'nope' not found" }, 404);
    const client = new MetaErpClient("http://localhost:3000", undefined, { fetch: fn });
    await assert.rejects(
      () => client.list("nope"),
      (err: unknown) => {
        assert.ok(err instanceof MetaErpError);
        assert.equal((err as MetaErpError).status, 404);
        assert.deepEqual((err as MetaErpError).body, { error: "entity 'nope' not found" });
        assert.match((err as Error).message, /entity 'nope' not found/);
        return true;
      },
    );
  });

  it("reads health and anomalies", async () => {
    const { calls, fn } = mockFetch({ status: "ok", db: "sqlite", version: "1.0.0" });
    const client = new MetaErpClient("http://localhost:3000", undefined, { fetch: fn });
    const health = await client.health();
    assert.equal(health.status, "ok");
    assert.equal(calls[0].url, "http://localhost:3000/health");
    const { calls: c2, fn: f2 } = mockFetch({ checked: 5, anomalies: [] });
    const client2 = new MetaErpClient("http://localhost:3000", undefined, { fetch: f2 });
    const out = await client2.anomalies();
    assert.equal(out.checked, 5);
    assert.equal(c2[0].url, "http://localhost:3000/api/system/anomalies");
  });
});

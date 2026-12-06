/**
 * meta-erp TypeScript SDK — fetch-based, no runtime dependencies.
 *
 * Works in Node 18+, Deno, and browsers (global `fetch`).
 *
 * ```ts
 * import { MetaErpClient } from "./src/index.js";
 *
 * const client = new MetaErpClient("http://localhost:3000", "token");
 * const products = await client.list<Product>("products");
 * ```
 *
 * Auth: pass the Bearer token from POST /api/login, or no token in
 * open mode (no `roles:` in schema.yaml). Every HTTP failure throws
 * {@link MetaErpError} with `status` and `body`.
 */

/** An HTTP error from the meta-erp server. */
export class MetaErpError extends Error {
  /** HTTP status code (0 when the server was unreachable). */
  readonly status: number;
  /** Parsed `{"error": ...}` body, or raw text when it is not JSON. */
  readonly body: unknown;

  constructor(status: number, body: unknown = null, message?: string) {
    super(
      message ??
        (body !== null && typeof body === "object" && "error" in body
          ? `${(body as { error: unknown }).error} (HTTP ${status})`
          : `meta-erp request failed (HTTP ${status})`),
    );
    this.name = "MetaErpError";
    this.status = status;
    this.body = body;
  }
}

/** A row of any entity: schema fields plus `id` and `_version`. */
export type Row = Record<string, unknown> & { id: string; _version: number };

export interface Health {
  status: string;
  db: string;
  version: string;
}

export interface ApprovalEntry {
  id: string;
  status: string;
  [key: string]: unknown;
}

export interface AnomaliesResult {
  checked: number;
  anomalies: unknown[];
}

export type FetchFn = typeof fetch;

export interface MetaErpClientOptions {
  /** Per-request timeout in milliseconds (default: no timeout). */
  timeoutMs?: number;
  /** Custom fetch implementation (tests, proxies, Deno). Defaults to global fetch. */
  fetch?: FetchFn;
}

export class MetaErpClient {
  readonly baseUrl: string;
  readonly token?: string;
  private readonly timeoutMs?: number;
  private readonly fetchFn: FetchFn;

  constructor(baseUrl: string, token?: string, options: MetaErpClientOptions = {}) {
    this.baseUrl = baseUrl.replace(/\/+$/, "");
    this.token = token;
    this.timeoutMs = options.timeoutMs;
    this.fetchFn = options.fetch ?? fetch;
  }

  // -- transport -----------------------------------------------------

  private async request<T>(
    method: string,
    path: string,
    body?: unknown,
    params?: Record<string, string | undefined>,
  ): Promise<T> {
    let url = this.baseUrl + path;
    if (params) {
      const query = new URLSearchParams();
      for (const [k, v] of Object.entries(params)) {
        if (v !== undefined) query.set(k, v);
      }
      const qs = query.toString();
      if (qs) url += "?" + qs;
    }
    const headers: Record<string, string> = { Accept: "application/json" };
    if (this.token) headers["Authorization"] = `Bearer ${this.token}`;
    const init: RequestInit = { method, headers };
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(body);
    }
    let response: Response;
    try {
      if (this.timeoutMs !== undefined) {
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), this.timeoutMs);
        try {
          response = await this.fetchFn(url, { ...init, signal: controller.signal });
        } finally {
          clearTimeout(timer);
        }
      } else {
        response = await this.fetchFn(url, init);
      }
    } catch (err) {
      throw new MetaErpError(0, null, `cannot reach ${url}: ${(err as Error).message}`);
    }
    const text = await response.text();
    let parsed: unknown = text;
    if (text) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = text;
      }
    }
    if (!response.ok) {
      throw new MetaErpError(response.status, parsed);
    }
    return parsed as T;
  }

  // -- meta ----------------------------------------------------------

  /** GET /health — liveness probe (public, no auth). */
  health(): Promise<Health> {
    return this.request<Health>("GET", "/health");
  }

  /** GET /api/schema — the whole business model as JSON. */
  schema<T = Record<string, unknown>>(): Promise<T> {
    return this.request<T>("GET", "/api/schema");
  }

  /** GET /api/openapi.json — the OpenAPI 3.0.3 document. */
  openapi<T = Record<string, unknown>>(): Promise<T> {
    return this.request<T>("GET", "/api/openapi.json");
  }

  // -- generic CRUD (catalogs, documents, registers) -----------------

  /** GET /api/{entity} — all rows of one entity. */
  list<T = Row>(entity: string): Promise<T[]> {
    return this.request<T[]>("GET", `/api/${encodeURIComponent(entity)}`);
  }

  /** GET /api/{entity}/{id} — one row by id. */
  get<T = Row>(entity: string, id: string): Promise<T> {
    return this.request<T>("GET", `/api/${encodeURIComponent(entity)}/${encodeURIComponent(id)}`);
  }

  /** POST /api/{entity} — create one row (fields + lines for documents). */
  create<T = Row>(entity: string, data: Record<string, unknown>): Promise<T> {
    return this.request<T>("POST", `/api/${encodeURIComponent(entity)}`, data);
  }

  /**
   * PUT /api/{entity}/{id} — partial update.
   * `data` must include the current `_version`; a stale version is a 409.
   * Posted documents cannot be edited — unpost them first.
   */
  update<T = Row>(entity: string, id: string, data: Record<string, unknown>): Promise<T> {
    return this.request<T>(
      "PUT",
      `/api/${encodeURIComponent(entity)}/${encodeURIComponent(id)}`,
      data,
    );
  }

  /** DELETE /api/{entity}/{id} — delete a row (draft documents only). */
  delete<T = { deleted: boolean; id: string }>(entity: string, id: string): Promise<T> {
    return this.request<T>(
      "DELETE",
      `/api/${encodeURIComponent(entity)}/${encodeURIComponent(id)}`,
    );
  }

  // -- documents -----------------------------------------------------

  /** POST /api/documents/{doc}/{id}/post — post a document. */
  postDocument<T = Record<string, unknown>>(doc: string, id: string): Promise<T> {
    return this.request<T>(
      "POST",
      `/api/documents/${encodeURIComponent(doc)}/${encodeURIComponent(id)}/post`,
    );
  }

  /** POST /api/documents/{doc}/{id}/unpost — unpost a document. */
  unpostDocument<T = Record<string, unknown>>(doc: string, id: string): Promise<T> {
    return this.request<T>(
      "POST",
      `/api/documents/${encodeURIComponent(doc)}/${encodeURIComponent(id)}/unpost`,
    );
  }

  /** POST /api/documents/{doc}/{id}/create-based-on/{target}. */
  createBasedOn<T = Row>(doc: string, id: string, target: string): Promise<T> {
    return this.request<T>(
      "POST",
      `/api/documents/${encodeURIComponent(doc)}/${encodeURIComponent(id)}/create-based-on/${encodeURIComponent(target)}`,
    );
  }

  // -- reports -------------------------------------------------------

  /** GET /api/reports/stock — balances by product + warehouse. */
  stockReport<T = unknown[]>(asOf?: string): Promise<T> {
    return this.request<T>("GET", "/api/reports/stock", undefined, { as_of: asOf });
  }

  /** GET /api/reports/trial-balance — per-account debit/credit/balance. */
  trialBalance<T = unknown>(asOf?: string): Promise<T> {
    return this.request<T>("GET", "/api/reports/trial-balance", undefined, { as_of: asOf });
  }

  /** GET /api/reports/cogs — revenue, FIFO COGS and profit per sale. */
  cogsReport<T = unknown>(): Promise<T> {
    return this.request<T>("GET", "/api/reports/cogs");
  }

  /** GET /api/reports/custom/{name} — a declarative report. */
  customReport<T = unknown>(name: string): Promise<T> {
    return this.request<T>("GET", `/api/reports/custom/${encodeURIComponent(name)}`);
  }

  // -- approval queue + anomalies ------------------------------------

  /**
   * POST /api/documents/{doc}/propose — validate + queue for approval.
   * Writes nothing; approve() writes the document as a draft.
   */
  propose<T = ApprovalEntry>(doc: string, data: Record<string, unknown>): Promise<T> {
    return this.request<T>("POST", `/api/documents/${encodeURIComponent(doc)}/propose`, data);
  }

  /** GET /api/approval/queue — pending proposed documents. */
  approvalQueue<T = ApprovalEntry[]>(): Promise<T> {
    return this.request<T>("GET", "/api/approval/queue");
  }

  /** POST /api/approval/{id}/approve — approve (writes a draft). */
  approve<T = Row>(queueId: string): Promise<T> {
    return this.request<T>("POST", `/api/approval/${encodeURIComponent(queueId)}/approve`);
  }

  /** POST /api/approval/{id}/reject — reject with an optional reason. */
  reject<T = ApprovalEntry>(queueId: string, reason?: string): Promise<T> {
    return this.request<T>(
      "POST",
      `/api/approval/${encodeURIComponent(queueId)}/reject`,
      reason !== undefined ? { reason } : {},
    );
  }

  /** GET /api/system/anomalies — heuristic anomaly flags. */
  anomalies(): Promise<AnomaliesResult> {
    return this.request<AnomaliesResult>("GET", "/api/system/anomalies");
  }

  /** GET /api/system/verify-integrity — hash-chain verdict. */
  verifyIntegrity<T = Record<string, unknown>>(): Promise<T> {
    return this.request<T>("GET", "/api/system/verify-integrity");
  }
}

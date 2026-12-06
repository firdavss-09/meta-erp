"""meta-erp Python client — zero-dependency, urllib only.

Covers the generic CRUD API (every catalog / document / register in
schema.yaml), document posting, the three core reports, the AI
approval queue and the anomaly detector. See docs/sdk.md for the
full endpoint list and the OpenAPI document at GET /api/openapi.json.
"""

import json
import urllib.error
import urllib.parse
import urllib.request


class MetaErpError(Exception):
    """An HTTP error from the meta-erp server.

    Attributes:
        status: HTTP status code (0 when the server was unreachable).
        body: the parsed JSON error body (``{"error": ...}``) or raw text.
        message: human-readable summary.
    """

    def __init__(self, status, body=None, message=None):
        self.status = status
        self.body = body
        self.message = message or "meta-erp request failed (status {})".format(status)
        super().__init__(self.message)

    def __str__(self):
        if isinstance(self.body, dict) and "error" in self.body:
            return "{} (HTTP {})".format(self.body["error"], self.status)
        return self.message


class MetaErpClient:
    """Client for a meta-erp server.

    Args:
        base_url: e.g. ``"http://localhost:3000"`` (trailing slash ok).
        token: Bearer token from POST /api/login, or None in open mode.
        timeout: per-request timeout in seconds.
    """

    def __init__(self, base_url, token=None, timeout=10):
        self.base_url = base_url.rstrip("/")
        self.token = token
        self.timeout = timeout

    # -- transport -----------------------------------------------------

    def _request(self, method, path, body=None, params=None):
        url = self.base_url + path
        if params:
            query = {k: v for k, v in params.items() if v is not None}
            if query:
                url += "?" + urllib.parse.urlencode(query)
        data = None
        headers = {"Accept": "application/json"}
        if self.token:
            headers["Authorization"] = "Bearer " + self.token
        if body is not None:
            data = json.dumps(body).encode("utf-8")
            headers["Content-Type"] = "application/json"
        request = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(request, timeout=self.timeout) as response:
                return self._parse(response)
        except urllib.error.HTTPError as exc:
            raise MetaErpError(exc.code, self._parse_error(exc)) from exc
        except urllib.error.URLError as exc:
            raise MetaErpError(0, None, "cannot reach {}: {}".format(url, exc.reason)) from exc

    @staticmethod
    def _parse(response):
        raw = response.read()
        if not raw:
            return None
        try:
            return json.loads(raw.decode("utf-8"))
        except (ValueError, UnicodeDecodeError):
            return raw.decode("utf-8", "replace")

    @staticmethod
    def _parse_error(exc):
        try:
            raw = exc.read()
        except Exception:
            return None
        if not raw:
            return None
        try:
            return json.loads(raw.decode("utf-8"))
        except (ValueError, UnicodeDecodeError):
            return raw.decode("utf-8", "replace")

    # -- meta ----------------------------------------------------------

    def health(self):
        """GET /health — liveness probe (public, no auth)."""
        return self._request("GET", "/health")

    def schema(self):
        """GET /api/schema — the whole business model as JSON."""
        return self._request("GET", "/api/schema")

    def openapi(self):
        """GET /api/openapi.json — the OpenAPI 3.0.3 document."""
        return self._request("GET", "/api/openapi.json")

    # -- generic CRUD (catalogs, documents, registers) -----------------

    def list(self, entity):
        """GET /api/{entity} — all rows of one entity."""
        return self._request("GET", "/api/{}".format(urllib.parse.quote(entity)))

    def get(self, entity, row_id):
        """GET /api/{entity}/{id} — one row by id."""
        return self._request(
            "GET",
            "/api/{}/{}".format(
                urllib.parse.quote(entity), urllib.parse.quote(str(row_id))
            ),
        )

    def create(self, entity, data):
        """POST /api/{entity} — create one row (fields + lines for documents)."""
        return self._request(
            "POST", "/api/{}".format(urllib.parse.quote(entity)), body=data
        )

    def update(self, entity, row_id, data):
        """PUT /api/{entity}/{id} — partial update.

        ``data`` must include the current ``_version`` (read it first);
        a stale version is a 409 MetaErpError. Posted documents cannot
        be edited — unpost them first.
        """
        return self._request(
            "PUT",
            "/api/{}/{}".format(
                urllib.parse.quote(entity), urllib.parse.quote(str(row_id))
            ),
            body=data,
        )

    def delete(self, entity, row_id):
        """DELETE /api/{entity}/{id} — delete a row (draft documents only)."""
        return self._request(
            "DELETE",
            "/api/{}/{}".format(
                urllib.parse.quote(entity), urllib.parse.quote(str(row_id))
            ),
        )

    # -- documents -----------------------------------------------------

    def post_document(self, doc, doc_id):
        """POST /api/documents/{doc}/{id}/post — post a document."""
        return self._request(
            "POST",
            "/api/documents/{}/{}/post".format(
                urllib.parse.quote(doc), urllib.parse.quote(str(doc_id))
            ),
        )

    def unpost_document(self, doc, doc_id):
        """POST /api/documents/{doc}/{id}/unpost — unpost a document."""
        return self._request(
            "POST",
            "/api/documents/{}/{}/unpost".format(
                urllib.parse.quote(doc), urllib.parse.quote(str(doc_id))
            ),
        )

    def create_based_on(self, doc, doc_id, target):
        """POST /api/documents/{doc}/{id}/create-based-on/{target}."""
        return self._request(
            "POST",
            "/api/documents/{}/{}/create-based-on/{}".format(
                urllib.parse.quote(doc),
                urllib.parse.quote(str(doc_id)),
                urllib.parse.quote(target),
            ),
        )

    # -- reports -------------------------------------------------------

    def stock_report(self, as_of=None):
        """GET /api/reports/stock — balances by product + warehouse."""
        return self._request("GET", "/api/reports/stock", params={"as_of": as_of})

    def trial_balance(self, as_of=None):
        """GET /api/reports/trial-balance — per-account debit/credit/balance."""
        return self._request(
            "GET", "/api/reports/trial-balance", params={"as_of": as_of}
        )

    def cogs_report(self):
        """GET /api/reports/cogs — revenue, FIFO COGS and profit per sale."""
        return self._request("GET", "/api/reports/cogs")

    def custom_report(self, name):
        """GET /api/reports/custom/{name} — a declarative report."""
        return self._request(
            "GET", "/api/reports/custom/{}".format(urllib.parse.quote(name))
        )

    # -- approval queue + anomalies ------------------------------------

    def propose(self, doc, data):
        """POST /api/documents/{doc}/propose — validate + queue for approval.

        Writes nothing; approve() writes the document as a draft.
        """
        return self._request(
            "POST",
            "/api/documents/{}/propose".format(urllib.parse.quote(doc)),
            body=data,
        )

    def approval_queue(self):
        """GET /api/approval/queue — pending proposed documents."""
        return self._request("GET", "/api/approval/queue")

    def approve(self, queue_id):
        """POST /api/approval/{id}/approve — approve (writes a draft)."""
        return self._request(
            "POST",
            "/api/approval/{}/approve".format(urllib.parse.quote(str(queue_id))),
        )

    def reject(self, queue_id, reason=None):
        """POST /api/approval/{id}/reject — reject with an optional reason."""
        body = {"reason": reason} if reason is not None else {}
        return self._request(
            "POST",
            "/api/approval/{}/reject".format(urllib.parse.quote(str(queue_id))),
            body=body,
        )

    def anomalies(self):
        """GET /api/system/anomalies — heuristic anomaly flags."""
        return self._request("GET", "/api/system/anomalies")

    def verify_integrity(self):
        """GET /api/system/verify-integrity — hash-chain verdict."""
        return self._request("GET", "/api/system/verify-integrity")

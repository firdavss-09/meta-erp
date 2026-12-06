"""Offline unit tests for the meta-erp Python SDK.

The transport (urllib.request.urlopen) is mocked — no server needed.

Run from sdk/python/::

    python3 -m unittest discover -s tests -v
"""

import io
import json
import unittest
from unittest.mock import patch

from meta_erp import MetaErpClient, MetaErpError


class FakeResponse:
    """Minimal stand-in for urllib's HTTPResponse (context manager)."""

    def __init__(self, payload, status=200):
        if isinstance(payload, (dict, list)):
            payload = json.dumps(payload)
        self._raw = payload.encode("utf-8")
        self.status = status

    def read(self):
        return self._raw

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


class ClientTest(unittest.TestCase):
    def setUp(self):
        self.client = MetaErpClient("http://localhost:3000/", token="tok-1")
        self.calls = []
        self._patcher = patch("urllib.request.urlopen", side_effect=self._urlopen)
        self._patcher.start()
        self.response = FakeResponse({"ok": True})

    def tearDown(self):
        self._patcher.stop()

    def _urlopen(self, request, timeout=None):
        self.calls.append(request)
        if isinstance(self.response, Exception):
            raise self.response
        return self.response

    def _last(self):
        request = self.calls[-1]
        body = request.data
        return (
            request.get_method(),
            request.full_url,
            request.get_header("Authorization"),
            json.loads(body.decode("utf-8")) if body else None,
        )

    def test_list(self):
        self.response = FakeResponse([{"id": "1", "name": "Laptop"}])
        rows = self.client.list("products")
        self.assertEqual(rows, [{"id": "1", "name": "Laptop"}])
        method, url, auth, _ = self._last()
        self.assertEqual((method, url), ("GET", "http://localhost:3000/api/products"))
        self.assertEqual(auth, "Bearer tok-1")

    def test_get_create_update_delete(self):
        self.response = FakeResponse({"id": "1", "name": "Laptop", "_version": 1})
        row = self.client.get("products", "1")
        self.assertEqual(row["name"], "Laptop")
        self.assertEqual(self._last()[0:2], ("GET", "http://localhost:3000/api/products/1"))

        self.response = FakeResponse({"id": "2", "name": "Mouse", "_version": 1}, status=201)
        created = self.client.create(
            "products", {"code": "M1", "name": "Mouse", "price": 25}
        )
        self.assertEqual(created["id"], "2")
        method, url, _, body = self._last()
        self.assertEqual((method, url), ("POST", "http://localhost:3000/api/products"))
        self.assertEqual(body["code"], "M1")

        self.response = FakeResponse({"id": "2", "name": "Mouse Pro", "_version": 2})
        updated = self.client.update("products", "2", {"name": "Mouse Pro", "_version": 1})
        self.assertEqual(updated["_version"], 2)
        method, url, _, body = self._last()
        self.assertEqual((method, url), ("PUT", "http://localhost:3000/api/products/2"))
        self.assertEqual(body["_version"], 1)

        self.response = FakeResponse({"deleted": True, "id": "2"})
        deleted = self.client.delete("products", "2")
        self.assertTrue(deleted["deleted"])
        self.assertEqual(self._last()[0:2], ("DELETE", "http://localhost:3000/api/products/2"))

    def test_post_and_unpost_document(self):
        self.response = FakeResponse({"posted": 1, "movements": 2})
        out = self.client.post_document("sales_invoice", "abc")
        self.assertEqual(out["posted"], 1)
        self.assertEqual(
            self._last()[0:2],
            ("POST", "http://localhost:3000/api/documents/sales_invoice/abc/post"),
        )
        self.response = FakeResponse({"posted": 0})
        out = self.client.unpost_document("sales_invoice", "abc")
        self.assertEqual(out["posted"], 0)

    def test_reports(self):
        self.response = FakeResponse([{"product": "p1", "quantity": 3}])
        rows = self.client.stock_report()
        self.assertEqual(rows[0]["quantity"], 3)
        self.assertEqual(self._last()[1], "http://localhost:3000/api/reports/stock")

        self.response = FakeResponse([{"product": "p1", "quantity": 3}])
        self.client.stock_report(as_of="2026-12-01")
        self.assertIn("as_of=2026-12-01", self._last()[1])

        self.response = FakeResponse({"accounts": []})
        self.client.trial_balance()
        self.assertEqual(self._last()[1], "http://localhost:3000/api/reports/trial-balance")

        self.response = FakeResponse({"rows": [], "totals": {}})
        self.client.cogs_report()
        self.assertEqual(self._last()[1], "http://localhost:3000/api/reports/cogs")

    def test_approval_flow(self):
        self.response = FakeResponse({"id": "q1", "status": "pending"})
        entry = self.client.propose(
            "sales_invoice", {"client": "c1", "lines": []}
        )
        self.assertEqual(entry["status"], "pending")
        method, url, _, body = self._last()
        self.assertEqual(
            (method, url),
            ("POST", "http://localhost:3000/api/documents/sales_invoice/propose"),
        )
        self.assertEqual(body["client"], "c1")

        self.response = FakeResponse([{"id": "q1", "status": "pending"}])
        queue = self.client.approval_queue()
        self.assertEqual(len(queue), 1)

        self.response = FakeResponse({"id": "d1", "posted": 0})
        approved = self.client.approve("q1")
        self.assertEqual(approved["posted"], 0)
        self.assertEqual(self._last()[1], "http://localhost:3000/api/approval/q1/approve")

        self.response = FakeResponse({"id": "q2", "status": "rejected"})
        rejected = self.client.reject("q2", reason="bad price")
        self.assertEqual(rejected["status"], "rejected")
        _, _, _, body = self._last()
        self.assertEqual(body, {"reason": "bad price"})

    def test_anomalies_and_health(self):
        self.response = FakeResponse({"checked": 5, "anomalies": []})
        out = self.client.anomalies()
        self.assertEqual(out["checked"], 5)
        self.assertEqual(self._last()[1], "http://localhost:3000/api/system/anomalies")

        self.response = FakeResponse({"status": "ok", "db": "sqlite", "version": "1.0.0"})
        health = self.client.health()
        self.assertEqual(health["status"], "ok")
        self.assertEqual(self._last()[1], "http://localhost:3000/health")

    def test_no_token_sends_no_auth_header(self):
        client = MetaErpClient("http://localhost:3000")
        self.response = FakeResponse([])
        client.list("products")
        self.assertIsNone(self.calls[-1].get_header("Authorization"))

    def test_http_error_raises_meta_erp_error(self):
        import urllib.error

        real = urllib.error.HTTPError(
            "http://localhost:3000/api/nope",
            404,
            "Not Found",
            {},
            io.BytesIO(b'{"error": "entity \'nope\' not found"}'),
        )
        with patch("urllib.request.urlopen", side_effect=real):
            with self.assertRaises(MetaErpError) as ctx:
                self.client.list("nope")
        err = ctx.exception
        self.assertEqual(err.status, 404)
        self.assertEqual(err.body, {"error": "entity 'nope' not found"})
        self.assertIn("entity 'nope' not found", str(err))

    def test_create_based_on(self):
        self.response = FakeResponse({"id": "d2", "posted": 0})
        out = self.client.create_based_on("purchase_order", "p1", "sales_invoice")
        self.assertEqual(out["id"], "d2")
        self.assertEqual(
            self._last()[1],
            "http://localhost:3000/api/documents/purchase_order/p1/create-based-on/sales_invoice",
        )


if __name__ == "__main__":
    unittest.main()

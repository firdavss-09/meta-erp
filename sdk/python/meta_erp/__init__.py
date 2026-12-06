"""meta-erp Python SDK — zero-dependency (urllib only).

Quickstart::

    from meta_erp import MetaErpClient

    client = MetaErpClient("http://localhost:3000", token="...")
    products = client.list("products")
    product = client.create("products", {"code": "P1", "name": "Laptop", "price": 1200})
    client.post_document("sales_invoice", invoice_id)

Auth: pass the Bearer token from POST /api/login, or run the server
in open mode (no ``roles:`` in schema.yaml) and pass no token.
Every failure raises :class:`MetaErpError` with ``status`` and ``body``.
"""

from .client import MetaErpClient, MetaErpError

__all__ = ["MetaErpClient", "MetaErpError"]
__version__ = "1.0.0"

# AI Approval Queue + Anomaly Detector (v1.0, block 3)

Two human-in-the-loop safety nets. Neither one writes business data
on its own: the queue holds AI proposals until a person decides, and
the detector only flags candidates — a human always makes the call.

## The approval queue

An AI client must never create a document directly. Instead it
proposes it:

```
POST /api/documents/{doc}/propose
Body: the document JSON, exactly as for POST /api/{doc}
      (header fields + optional "date" + "lines")
  -> 201 { "queue_id": "<uuid>", "status": "pending" }
```

The proposal is **validated exactly like a create** — it is run
through the same shared insert path (`api::create_in_tx`: same
coerce, same enum checks, same unknown-field rejection) inside a
transaction that is always rolled back. A proposal that passes here
will pass at approval time unless the data changed in between. On
top of the create path, every reference-typed value (header and
lines) must resolve to an existing catalog row — the engine's
create path does not check references (reference columns carry no
FOREIGN KEY), so the queue checks them itself, at propose time and
again at approve time. The trial insert writes nothing: no document
row, no lines, no audit row. Only one `_approval_queue` row is
stored (`id`, `document`, `payload_json`, `proposed_by` from auth —
`null` in open mode, `status = pending`, `created_at`). The table
is created lazily with `CREATE TABLE IF NOT EXISTS` on first use,
not in `db::init_from_schema` (same pattern as `_report_variants`).

A human then decides:

```
GET  /api/approval/queue            -> [ {id, document, payload, proposed_by,
                                          status, reason, created_at, decided_at} ]
                                          newest first, pending and decided
POST /api/approval/{id}/approve    -> 201 with the created document
POST /api/approval/{id}/reject     Body: {"reason": "..."} (optional)
                                    -> { "queue_id", "status": "rejected" }
```

* **Approve** inserts the document through the same shared insert
  path the API create uses, and marks the queue row `approved`, in
  one transaction. The document is created as a **draft**
  (`posted = 0`) — it is never auto-posted; posting stays a separate
  human step. If the insert fails at approval time (e.g. the product
  was deleted after the proposal), the transaction rolls back, the
  queue row **stays pending**, and the error is returned — approve
  again after fixing the cause, or reject.
* **Reject** writes nothing to the database. The proposal simply
  never becomes a document.
* Approving or rejecting an already-decided entry is `409 Conflict`;
  an unknown queue id is `404`.

UI: `GET /ui/approval` (sidebar: System & Integrity → Approval
queue) lists the queue with Approve / Reject buttons. The buttons
POST JSON to the API endpoints and refresh the fragment — the same
pattern the report designer uses for its JSON API calls.

Auth (RBAC mode): proposing needs the document's `create`
permission; listing needs `("approval", "read")`, approving /
rejecting needs `("approval", "decide")` — a synthetic entity, so
only roles granted it (admin `*`/`*`) may decide. In open mode
everything is allowed, as usual.

## The anomaly detector

```
GET /api/system/anomalies
  -> { "checked": <documents examined>,
       "anomalies": [ { "kind", "severity", "document"?, "detail" } ] }
```

Pure checks over the current pool data, generic over the schema
(no hard-coded document names):

| kind | severity | rule |
|---|---|---|
| `unbalanced_ledger` | high | trial balance total != 0 (total debit vs total credit). Only when the schema has an accounting register. |
| `zero_total` | medium | a **posted** document whose lines sum to quantity × price == 0. |
| `duplicate_document` | high | two or more **posted** documents of the same type, same client, same calendar day, same (non-zero) total — a possible double-billing. |
| `price_outlier` | low | a document line (draft or posted) whose price deviates more than 3× from that product's latest `price_history` entry, in either direction. Only when the schema has a `price_history` register. Zero/negative prices are skipped here — the zero-total check owns them. |
| stock-negative attempts | — | **not reported**: the engine records no refused postings anywhere (the audit log only records successful writes; a failed post leaves no row), so there is nothing to count. |

## Honest limits

* **The detector flags candidates, it does not prove errors.**
  A sale price legitimately exceeds the last purchase price
  (markup), so `price_outlier` fires on real business too. Two
  identical invoices on the same day can be two real sales. Every
  hit needs a human to look at the document and decide.
* **It cannot see fraud that is internally consistent.** A
  document that is balanced, correctly priced, non-duplicated and
  properly posted is invisible to every check here — including a
  completely invented sale, if its numbers add up. That is what
  the approval queue, the hash-chained audit log
  (`/api/system/verify-integrity`) and segregation of duties are
  for; this detector is one layer, not a guarantee.
* **It only sees what is in the database.** Drafts are scanned for
  price outliers only; zero-total and duplicate checks look at
  posted documents. A document that was never entered cannot be
  flagged.
* **Severity is a hint, not a verdict.** `high` means "look at this
  first" (an unbalanced ledger breaks double-entry; a duplicate may
  be a double-billing), not "this is certainly wrong".

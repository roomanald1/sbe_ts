import argparse
import hashlib
import json
import math
import re
import time
from pathlib import Path
from common import api, collect, compact, emit, save, now

MARK_EVIDENCE_RETENTION_MS = 30 * 60 * 1_000
MARK_EVIDENCE_SAMPLE_INTERVAL_MS = 1_000
MARK_EVIDENCE_FRESHNESS_MS = 5_000
MARK_EVIDENCE_MAX_SYMBOLS = 256
MARK_EVIDENCE_MAX_PER_SYMBOL = MARK_EVIDENCE_RETENTION_MS // MARK_EVIDENCE_SAMPLE_INTERVAL_MS
MARK_EVIDENCE_MAX_RECORDS = 128 * MARK_EVIDENCE_MAX_PER_SYMBOL
# Keep the collector's existing compact-body diagnostic cap. The 64 MB
# reconciliation source-file cap remains separate; exceeding either bound
# fails closed rather than truncating source history or claiming completeness.
MARK_EVIDENCE_MAX_BYTES = 16_000_000
MARK_EVIDENCE_PAGE_SIZE = 500
MARK_EVIDENCE_MAX_PAGES_PER_SYMBOL = (
    MARK_EVIDENCE_MAX_PER_SYMBOL + MARK_EVIDENCE_PAGE_SIZE - 1
) // MARK_EVIDENCE_PAGE_SIZE
PORTFOLIO_INTERVAL_PAGE_SIZE = 500
PORTFOLIO_INTERVAL_MAX_PAGES = 200
PORTFOLIO_INTERVAL_MAX_ROWS = PORTFOLIO_INTERVAL_PAGE_SIZE * PORTFOLIO_INTERVAL_MAX_PAGES
PORTFOLIO_INTERVAL_PAGE_MAX_BYTES = 32_000_000
MATCH_LEDGER_PAGE_SIZE = 500
MATCH_LEDGER_MAX_PAGES = 200
MATCH_LEDGER_MAX_ROWS = MATCH_LEDGER_PAGE_SIZE * MATCH_LEDGER_MAX_PAGES
MATCH_LEDGER_MAX_BYTES = 32_000_000


def _canonical_sha256(value):
    encoded = json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()
    return hashlib.sha256(encoded).hexdigest()


def _valid_market_symbol(symbol):
    return (
        isinstance(symbol, str)
        and len(symbol) <= 32
        and re.fullmatch(r"[A-Za-z0-9]+-[A-Za-z0-9]+", symbol) is not None
    )


def _validate_market_mark_row(row, symbol):
    if not isinstance(row, dict):
        raise ValueError("Paper Exchange market mark evidence row is malformed")
    source_epoch = row.get("source_epoch")
    source_cursor = row.get("source_cursor")
    source_record_id = row.get("source_record_id")
    evidence_cursor = row.get("evidence_cursor")
    timestamp = row.get("quote_timestamp_ms")
    bid = row.get("bid")
    ask = row.get("ask")
    if (
        row.get("symbol") != symbol
        or not isinstance(source_epoch, str)
        or not source_epoch
        or len(source_epoch) > 256
        or type(source_cursor) is not int
        or source_cursor <= 0
        or source_cursor > 2**63 - 1
        or not isinstance(source_record_id, str)
        or len(source_record_id) > 512
        or source_record_id != f"paper-book:v1:{source_epoch}:{symbol}:{source_cursor}"
        or type(evidence_cursor) is not int
        or evidence_cursor <= 0
        or evidence_cursor > 2**63 - 1
        or type(timestamp) is not int
        or timestamp <= 0
        or timestamp > 2**63 - 1
        or isinstance(bid, bool)
        or not isinstance(bid, (int, float))
        or not math.isfinite(bid)
        or bid <= 0
        or isinstance(ask, bool)
        or not isinstance(ask, (int, float))
        or not math.isfinite(ask)
        or ask < bid
    ):
        raise ValueError("Paper Exchange market mark evidence identity or quote is invalid")


def collect_market_mark_history(position_intervals):
    """Collect bounded durable PEx mark pages only for PM interval symbols."""
    if not isinstance(position_intervals, list):
        raise ValueError("PM portfolio interval rows are unavailable for mark collection")
    symbols = set()
    for interval in position_intervals:
        if isinstance(interval, str):
            if not _valid_market_symbol(interval):
                raise ValueError("PM portfolio interval symbol manifest is malformed")
            symbols.add(interval.upper())
            if len(symbols) > MARK_EVIDENCE_MAX_SYMBOLS:
                raise ValueError("PM mark evidence symbol coverage exceeded its bounded cap")
            continue
        if not isinstance(interval, dict):
            raise ValueError("PM portfolio interval row is malformed")
        valuations = interval.get("position_valuations", [])
        if not isinstance(valuations, list):
            raise ValueError("PM portfolio interval valuations are malformed")
        for valuation in valuations:
            if not isinstance(valuation, dict):
                raise ValueError("PM position valuation row is malformed")
            symbol = valuation.get("symbol")
            if not _valid_market_symbol(symbol):
                raise ValueError("PM position valuation symbol is invalid")
            symbols.add(symbol.upper())
            if len(symbols) > MARK_EVIDENCE_MAX_SYMBOLS:
                raise ValueError("PM mark evidence symbol coverage exceeded its bounded cap")

    pages = []
    marks = []
    sampled_source_ids = set()
    cumulative_row_bytes = 0
    for symbol in sorted(symbols):
        cursor = 0
        previous_evidence_cursor = 0
        symbol_mark_count = 0
        symbol_page_count = 0
        while True:
            symbol_page_count += 1
            if symbol_page_count > MARK_EVIDENCE_MAX_PAGES_PER_SYMBOL:
                raise ValueError(f"Paper Exchange market mark snapshot is incomplete: page cap exceeded for {symbol}")
            response = api(
                "paper_exchange",
                "market-mark-evidence",
                params={"symbol": symbol, "after_cursor": cursor, "limit": MARK_EVIDENCE_PAGE_SIZE},
                max_bytes=1_000_000,
            )
            path = save(response, "paper_exchange-market-mark-evidence-page")
            pages.append({
                "symbol": symbol,
                "evidence": path,
                "bytes": response.get("bytes"),
                "route": response.get("route"),
            })
            page = response.get("body")
            if (
                not isinstance(page, dict)
                or type(page.get("contract_version")) is not int
                or page.get("contract_version") != 1
                or type(page.get("retention_ms")) is not int
                or page.get("retention_ms") != MARK_EVIDENCE_RETENTION_MS
                or type(page.get("sample_interval_ms")) is not int
                or page.get("sample_interval_ms") != MARK_EVIDENCE_SAMPLE_INTERVAL_MS
                or type(page.get("freshness_max_age_ms")) is not int
                or page.get("freshness_max_age_ms") != MARK_EVIDENCE_FRESHNESS_MS
                or not isinstance(page.get("evidence"), list)
                or len(page["evidence"]) > MARK_EVIDENCE_PAGE_SIZE
                or not all(isinstance(row, dict) for row in page["evidence"])
                or type(page.get("has_more")) is not bool
            ):
                raise ValueError(f"Paper Exchange market mark page contract is incomplete for {symbol}")
            page_marks = page["evidence"]
            has_more = page["has_more"]
            next_cursor = page.get("next_cursor")
            if has_more:
                if (
                    not page_marks
                    or type(next_cursor) is not int
                    or next_cursor != page_marks[-1].get("evidence_cursor")
                ):
                    raise ValueError(f"Paper Exchange market mark page cursor is incomplete for {symbol}")
            elif next_cursor is not None:
                raise ValueError(f"Paper Exchange market mark terminal cursor is inconsistent for {symbol}")

            for row in page_marks:
                _validate_market_mark_row(row, symbol)
                if row["evidence_cursor"] <= previous_evidence_cursor:
                    raise ValueError(f"Paper Exchange market mark evidence cursor is inconsistent for {symbol}")
                previous_evidence_cursor = row["evidence_cursor"]
                identity = (row["source_epoch"], row["source_cursor"], row["source_record_id"])
                if identity in sampled_source_ids:
                    raise ValueError("Paper Exchange market mark history contains duplicate identities")
                sampled_source_ids.add(identity)
                marks.append(row)
                symbol_mark_count += 1
                cumulative_row_bytes += len(
                    json.dumps(row, separators=(",", ":"), allow_nan=False).encode()
                )
                if len(marks) > MARK_EVIDENCE_MAX_RECORDS:
                    raise ValueError("Paper Exchange market mark snapshot is incomplete: bounded global record cap exceeded")
            if symbol_mark_count > MARK_EVIDENCE_MAX_PER_SYMBOL:
                raise ValueError(f"Paper Exchange market mark snapshot is incomplete: per-symbol record cap exceeded for {symbol}")
            if cumulative_row_bytes > MARK_EVIDENCE_MAX_BYTES:
                raise ValueError(f"Paper Exchange market mark snapshot is incomplete: normalized rows exceeded the {MARK_EVIDENCE_MAX_BYTES}-byte compact payload cap")
            if not has_more:
                break
            if symbol_page_count >= MARK_EVIDENCE_MAX_PAGES_PER_SYMBOL:
                raise ValueError(f"Paper Exchange market mark snapshot is incomplete: per-symbol record cap exceeded for {symbol}")
            cursor = next_cursor

    body = {
        "schema_version": 1,
        "source_system": "paper_exchange.market_data_cache",
        "complete": True,
        "retention_ms": MARK_EVIDENCE_RETENTION_MS,
        "sample_interval_ms": MARK_EVIDENCE_SAMPLE_INTERVAL_MS,
        "freshness_max_age_ms": MARK_EVIDENCE_FRESHNESS_MS,
        "queried_symbols": sorted(symbols),
        "complete_symbols": sorted(symbols),
        "marks": marks,
        "page_evidence": pages,
    }
    encoded = json.dumps(body, separators=(",", ":"), allow_nan=False).encode()
    if len(encoded) > MARK_EVIDENCE_MAX_BYTES:
        raise ValueError(f"Paper Exchange market mark snapshot is incomplete: encoded bundle exceeded the {MARK_EVIDENCE_MAX_BYTES}-byte compact payload cap")
    aggregate = {
        "service": "paper_exchange",
        "route": "/internal/market-mark-evidence",
        "application_status": 200,
        "bytes": len(encoded),
        "body": body,
        "collector_bundle": True,
    }
    aggregate_path = save(aggregate, "paper_exchange-market-mark-evidence-complete")
    if Path(aggregate_path).stat().st_size > 64_000_000:
        raise ValueError("Paper Exchange market mark source exceeded the 64 MB evidence-file cap")
    return {
        "status": "COLLECTED",
        "service": "paper_exchange",
        "endpoint": "market-mark-evidence",
        "timestamp": now(),
        "bytes": len(encoded),
        "records": len(marks),
        "symbols": len(symbols),
        "evidence": aggregate_path,
        "body": body,
        "collector_bundle": True,
        "page_evidence": pages,
    }


def collect_match_evidence_ledger():
    """Collect the bounded observed PEx match ledger without upgrading its evidence."""
    pages = []
    rows = []
    cursor = 0
    pinned_epoch = None
    pinned_max_cursor = None
    cumulative_row_bytes = 0
    identity_complete = True

    for _ in range(MATCH_LEDGER_MAX_PAGES):
        params = {"after_cursor": cursor, "limit": MATCH_LEDGER_PAGE_SIZE}
        response = api(
            "paper_exchange", "match-evidence-ledger", params=params,
            max_bytes=1_000_000,
        )
        path = save(response, "paper_exchange-match-evidence-ledger-page")
        page = response.get("body")
        if not isinstance(page, dict):
            raise ValueError("Paper Exchange match-evidence page is malformed")
        source_epoch = page.get("source_epoch")
        max_cursor = page.get("max_cursor")
        page_rows = page.get("rows")
        if (
            page.get("schema_version") != "paper_exchange_match_ledger:v1"
            or page.get("evidence_kind") != "paper_exchange_match_evidence"
            or page.get("capture_scope") != "matches_with_caller_supplied_order_id_only"
            or page.get("reconciliation_eligible") is not False
            or page.get("history_complete") is not False
            or page.get("cursor_kind") != "match_fill"
            or not isinstance(source_epoch, str)
            or re.fullmatch(r"[0-9a-f]{32}", source_epoch) is None
            or type(page.get("identity_complete")) is not bool
            or type(page.get("page_complete")) is not bool
            or type(page.get("after_cursor")) is not int
            or page.get("after_cursor") != cursor
            or type(max_cursor) is not int
            or max_cursor < cursor
            or not isinstance(page_rows, list)
            or type(page.get("page_size")) is not int
            or page.get("page_size") != len(page_rows)
            or len(page_rows) > MATCH_LEDGER_PAGE_SIZE
        ):
            raise ValueError("Paper Exchange match-evidence page contract is invalid")
        if pinned_epoch is None:
            pinned_epoch = source_epoch
            pinned_max_cursor = max_cursor
            if pinned_max_cursor > MATCH_LEDGER_MAX_ROWS:
                raise ValueError("Paper Exchange match-evidence row count exceeds its fixed bound")
        elif source_epoch != pinned_epoch or max_cursor != pinned_max_cursor:
            raise ValueError("Paper Exchange match-evidence epoch or maximum cursor changed during collection")

        expected_cursors = list(range(cursor + 1, cursor + len(page_rows) + 1))
        actual_cursors = []
        for row in page_rows:
            if not isinstance(row, dict):
                raise ValueError("Paper Exchange match-evidence row is malformed")
            source_cursor = row.get("source_cursor")
            if type(source_cursor) is not int or source_cursor <= 0:
                raise ValueError("Paper Exchange match-evidence row cursor is invalid")
            actual_cursors.append(source_cursor)
            row_size = len(json.dumps(row, separators=(",", ":"), allow_nan=False).encode())
            cumulative_row_bytes += row_size
            if cumulative_row_bytes > MATCH_LEDGER_MAX_BYTES:
                raise ValueError("Paper Exchange match-evidence rows exceeded their fixed byte bound")
        if actual_cursors != expected_cursors:
            raise ValueError("Paper Exchange match-evidence pages contain a cursor gap")
        identity_complete = identity_complete and page["identity_complete"]
        rows.extend(page_rows)
        if len(rows) > MATCH_LEDGER_MAX_ROWS:
            raise ValueError("Paper Exchange match-evidence row count exceeds its fixed bound")
        next_cursor = page.get("next_cursor")
        pages.append({
            "evidence": path,
            "bytes": response.get("bytes"),
            "route": response.get("route"),
            "after_cursor": cursor,
            "next_cursor": next_cursor,
            "max_cursor": max_cursor,
            "row_count": len(page_rows),
        })

        if page["page_complete"]:
            if cursor + len(page_rows) != pinned_max_cursor:
                raise ValueError("Paper Exchange match-evidence terminal page does not reach the pinned maximum cursor")
            body = dict(page)
            body.update({
                "after_cursor": 0,
                "next_cursor": None,
                "max_cursor": pinned_max_cursor,
                "page_size": len(rows),
                "page_complete": True,
                "identity_complete": identity_complete,
                "history_complete": False,
                "reconciliation_eligible": False,
                "rows": rows,
                "collector_pagination_complete": True,
                "collector_page_count": len(pages),
                "page_evidence": pages,
            })
            break
        if type(next_cursor) is not int or next_cursor != cursor + len(page_rows) or not page_rows:
            raise ValueError("Paper Exchange match-evidence cursor did not advance consistently")
        cursor = next_cursor
    else:
        raise ValueError("Paper Exchange match-evidence exceeded its bounded page count")

    encoded = json.dumps(body, separators=(",", ":"), allow_nan=False).encode()
    if len(encoded) > MATCH_LEDGER_MAX_BYTES:
        raise ValueError("Paper Exchange match-evidence bundle exceeded its fixed byte bound")
    aggregate = {
        "service": "paper_exchange",
        "route": "/internal/orders/match/ledger",
        "application_status": 200,
        "bytes": len(encoded),
        "body": body,
        "collector_bundle": True,
    }
    evidence = save(aggregate, "paper_exchange-match-evidence-ledger-complete")
    if Path(evidence).stat().st_size > 64_000_000:
        raise ValueError("Paper Exchange match-evidence source exceeded the 64 MB evidence-file cap")
    return {
        "status": "COLLECTED",
        "service": "paper_exchange",
        "endpoint": "match-evidence-ledger",
        "timestamp": now(),
        "bytes": len(encoded),
        "records": len(rows),
        "evidence": evidence,
        "body": body,
        "collector_bundle": True,
        "page_evidence": pages,
    }


def valid_financial_snapshot_body(body):
    if not isinstance(body, dict):
        return False
    coverage = body.get("ledger_coverage")
    if not isinstance(coverage, dict):
        return False
    count_fields = (
        "trade_rows", "known_fee_fills", "unknown_fee_fills",
        "fee_currency_unknown_rows", "fee_cashflow_currency_mismatch_rows",
        "parent_order_linked_rows", "rows_without_parent_order_id",
        "timestamp_order_inversion_rows",
    )
    if any(
        type(coverage.get(key)) is not int or coverage[key] < 0
        for key in count_fields
    ):
        return False
    return (
        bool(body.get("snapshot_id"))
        and body.get("snapshot_consistency") == "single_locked_ledger_clone"
        and body.get("ledger_snapshot_consistent") is True
        and body.get("execution_mode") == "paper"
        and all(isinstance(body.get(key), dict) for key in (
            "account", "positions", "realized_pnl", "fee_summary", "fee_rates"
        ))
        and coverage.get("independent_execution_ledger_reconciled") is False
        and coverage["known_fee_fills"] + coverage["unknown_fee_fills"]
            == coverage["trade_rows"]
        and coverage["parent_order_linked_rows"] + coverage["rows_without_parent_order_id"]
            == coverage["trade_rows"]
    )

def collect_paged_source(service, endpoint, cursor_name, page_size=500, cap=200):
    """Collect a bounded cursor/offset history and retain every source page."""
    if endpoint == "portfolio-evidence-intervals" and (
        page_size > PORTFOLIO_INTERVAL_PAGE_SIZE
        or cap > PORTFOLIO_INTERVAL_MAX_PAGES
    ):
        raise ValueError("PM portfolio interval paging exceeds its fixed page or page-count bound")
    pages = []
    rows = []
    cursor = 0
    expected_total = None
    identity = None
    pinned_max_cursor = None
    pinned_source_epoch = None
    cumulative_row_bytes = 0
    last_populated_page_untruncated = None
    interval_count = 0
    interval_ids = set()
    interval_symbols = set()
    interval_rows_complete = True
    interval_source_total = None
    for _ in range(cap):
        params = {"limit": page_size, cursor_name: cursor}
        if (service == "paper_exchange" and endpoint == "financial-evidence"
                and pinned_max_cursor is not None):
            params["through_cursor"] = pinned_max_cursor
            params["through_epoch"] = pinned_source_epoch
        response = api(
            service, endpoint, params=params,
            max_bytes=32_000_000 if endpoint == "portfolio-evidence-intervals" else 4_000_000,
        )
        page = response.get("body")
        if not isinstance(page, dict):
            raise ValueError(f"{service}.{endpoint} page is not an object")
        path = save(response, f"{service}-{endpoint}-page")
        page_reference = {
            "evidence": path,
            "bytes": response.get("bytes"),
            "route": response.get("route"),
        }
        pages.append(page_reference)
        if endpoint == "trades":
            page_rows = page.get("trades")
            total = page.get("total")
            if (not isinstance(page_rows, list) or type(total) is not int
                    or page.get("has_older") not in (False, None)
                    or (expected_total is not None and total != expected_total)):
                raise ValueError("PM trade page lacks stable complete-history coverage")
            expected_total = total
            cumulative_row_bytes += sum(len(json.dumps(row, separators=(",", ":"))) for row in page_rows)
            if cumulative_row_bytes > 64_000_000:
                raise ValueError("PM fill evidence exceeded the bounded collection size")
            rows.extend(page_rows)
            next_cursor = page.get("next_offset")
            if next_cursor is None:
                if len(rows) != total:
                    raise ValueError("PM trade pages do not cover the declared total")
                body = {"trades": rows, "total": total, "has_older": False,
                        "collector_complete": True, "page_evidence": pages}
                break
            if type(next_cursor) is not int or next_cursor <= cursor or next_cursor != len(rows):
                raise ValueError("PM trade paging cursor is inconsistent")
            cursor = next_cursor
        elif endpoint == "portfolio-evidence-intervals":
            page_rows = page.get("intervals")
            response_bytes = response.get("bytes")
            if (
                not isinstance(page_rows, list)
                or len(page_rows) > page_size
                or type(page.get("schema_version")) is not int
                or type(page.get("truncated")) is not bool
                or response.get("service") != "positions"
                or response.get("application_status") != 200
                or not isinstance(response.get("route"), str)
                or response["route"].split("?", 1)[0]
                != "/positions/portfolio-evidence/intervals"
                or type(response_bytes) is not int
                or response_bytes < 0
                or response_bytes > PORTFOLIO_INTERVAL_PAGE_MAX_BYTES
            ):
                raise ValueError("PM portfolio interval page is malformed")
            page_schema = page["schema_version"]
            if page_rows:
                last_populated_page_untruncated = page.get("truncated") is False
            if identity is None:
                identity = page_schema
            elif identity != page_schema:
                raise ValueError("PM portfolio interval schema changed during collection")
            next_cursor = page.get("next_cursor")
            if next_cursor is not None and (type(next_cursor) is not int or next_cursor <= cursor):
                raise ValueError("PM portfolio interval cursor is inconsistent")
            if page.get("truncated") is True and (next_cursor is None or not page_rows):
                raise ValueError("PM portfolio interval history is truncated without a progressing page")
            page_source_total = page.get("total_intervals", page.get("total"))
            if page_source_total is not None:
                if type(page_source_total) is not int or page_source_total < 0:
                    raise ValueError("PM portfolio interval source total is malformed")
                if interval_source_total is None:
                    interval_source_total = page_source_total
                elif interval_source_total != page_source_total:
                    raise ValueError("PM portfolio interval source total changed during collection")
            first_evidence_id = None
            last_evidence_id = None
            for row in page_rows:
                if not isinstance(row, dict):
                    raise ValueError("PM portfolio interval row is malformed")
                evidence_id = row.get("evidence_id")
                if not isinstance(evidence_id, str) or not evidence_id or len(evidence_id) > 512:
                    raise ValueError("PM portfolio interval row identity is malformed")
                if evidence_id in interval_ids:
                    raise ValueError("PM portfolio interval evidence ID is duplicated")
                interval_ids.add(evidence_id)
                if len(interval_ids) > PORTFOLIO_INTERVAL_MAX_ROWS:
                    raise ValueError("PM portfolio interval row count exceeds its fixed bound")
                first_evidence_id = first_evidence_id or evidence_id
                last_evidence_id = evidence_id
                interval_rows_complete = interval_rows_complete and row.get("complete") is True
                valuations = row.get("position_valuations", [])
                if not isinstance(valuations, list):
                    raise ValueError("PM portfolio interval valuations are malformed")
                for valuation in valuations:
                    if not isinstance(valuation, dict):
                        raise ValueError("PM position valuation row is malformed")
                    symbol = valuation.get("symbol")
                    if not _valid_market_symbol(symbol):
                        raise ValueError("PM position valuation symbol is invalid")
                    interval_symbols.add(symbol.upper())
                    if len(interval_symbols) > MARK_EVIDENCE_MAX_SYMBOLS:
                        raise ValueError("PM portfolio interval symbol coverage exceeded its bounded cap")
            interval_count += len(page_rows)
            if interval_count > PORTFOLIO_INTERVAL_MAX_ROWS:
                raise ValueError("PM portfolio interval row count exceeds its fixed bound")
            page_reference.update({
                "after_cursor": cursor,
                "next_cursor": next_cursor,
                "schema_version": page_schema,
                "coverage": page.get("coverage"),
                "truncated": page["truncated"],
                "row_count": len(page_rows),
                "first_evidence_id": first_evidence_id,
                "last_evidence_id": last_evidence_id,
                "source_total_intervals": page_source_total,
                "evidence_sha256": _canonical_sha256(response),
            })
            if next_cursor is None:
                if page.get("truncated") is True:
                    raise ValueError("PM portfolio interval history ended while truncated")
                # The empty terminal page can describe only its own lack of a
                # durable checkpoint. It must not overwrite coverage for the
                # populated pages collected before it. Pagination completeness
                # establishes that the retained rows cover the source; row
                # completeness remains an independent, fail-closed condition.
                # Intermediate pages may be marked truncated because their
                # cursor advertises another page. The source is complete only
                # when pagination reaches an untruncated terminal page and the
                # final populated page itself was untruncated. Cursor progress
                # is validated above for every intermediate page.
                complete_pages = (
                    page.get("truncated") is False
                    and (last_populated_page_untruncated is not False)
                )
                coverage = (
                    "pm_internal_complete"
                    if complete_pages and interval_count > 0 and interval_rows_complete
                    else "pm_internal_incomplete"
                    if interval_count > 0
                    else page.get("coverage")
                )
                if interval_source_total is not None and interval_source_total != interval_count:
                    raise ValueError("PM portfolio interval pages do not cover the source total")
                page_manifest = {
                    "schema_version": 1,
                    "source_schema_version": identity,
                    "page_count": len(pages),
                    "interval_count": interval_count,
                    "source_total_intervals": interval_source_total,
                    "coverage": coverage,
                    "truncated": not complete_pages,
                    "complete": bool(complete_pages and interval_rows_complete and interval_count),
                    "pages": pages,
                }
                body = {
                    "schema_version": identity,
                    "coverage": coverage,
                    "truncated": not complete_pages,
                    "next_cursor": None,
                    "collector_complete": True,
                    "total_intervals": interval_count,
                    "position_symbols": sorted(interval_symbols),
                    "page_reference_manifest": page_manifest,
                }
                record_count = interval_count
                break
            cursor = next_cursor
        else:
            current = (page.get("source_epoch"), page.get("max_cursor"))
            if identity is None:
                identity = current
                pinned_source_epoch = current[0]
                pinned_max_cursor = current[1]
                if not isinstance(pinned_source_epoch, str) or not pinned_source_epoch:
                    raise ValueError("Paper Exchange event source epoch is malformed")
                if type(pinned_max_cursor) is not int or pinned_max_cursor < 0:
                    raise ValueError("Paper Exchange event snapshot cursor is malformed")
            elif (current[0] != identity[0]
                    or current[1] != pinned_max_cursor):
                raise ValueError("Paper Exchange epoch or maximum cursor changed during collection")
            page_rows = page.get("events")
            if not isinstance(page_rows, list) or page.get("after_cursor") != cursor:
                raise ValueError("Paper Exchange event page is malformed")
            rows.extend(page_rows)
            cumulative_row_bytes += sum(len(json.dumps(row, separators=(",", ":"))) for row in page_rows)
            if cumulative_row_bytes > 64_000_000:
                raise ValueError("Paper Exchange financial evidence exceeded the bounded collection size")
            next_cursor = page.get("next_cursor")
            if page.get("page_complete") is True:
                if cursor != 0 and page_rows and page_rows[0].get("source_cursor") != cursor + 1:
                    raise ValueError("Paper Exchange event pages have a cursor gap")
                if len(rows) != page.get("max_cursor"):
                    raise ValueError("Paper Exchange event history is incomplete")
                body = dict(page)
                body.update({"after_cursor": 0, "next_cursor": None,
                             "max_cursor": len(rows), "page_size": len(rows),
                             "events": rows, "page_evidence": pages})
                break
            if type(next_cursor) is not int or next_cursor <= cursor:
                raise ValueError("Paper Exchange event cursor is inconsistent")
            if page_rows and page_rows[0].get("source_cursor") != cursor + 1:
                raise ValueError("Paper Exchange event pages have a cursor gap")
            cursor = next_cursor
    else:
        raise ValueError(f"{service}.{endpoint} exceeded bounded page count")

    if endpoint != "portfolio-evidence-intervals":
        record_count = len(rows)
    normalized_route = {
        ("positions", "trades"): "/positions/trades",
        ("positions", "portfolio-evidence-intervals"): "/positions/portfolio-evidence/intervals",
        ("paper_exchange", "financial-evidence"): "/internal/financial/evidence",
    }[(service, endpoint)]
    encoded = json.dumps(body, separators=(",", ":"), allow_nan=False).encode()
    aggregate = {"service": service, "route": normalized_route,
                 "application_status": 200, "bytes": len(encoded),
                 "body": body, "collector_bundle": True}
    return {"status": "COLLECTED", "service": service, "endpoint": endpoint,
            "timestamp": now(), "bytes": len(encoded), "records": record_count,
            "evidence": save(aggregate, f"{service}-{endpoint}-complete"),
            "body": body, "collector_bundle": True, "page_evidence": pages}
def main():
    parser = argparse.ArgumentParser()
    parser.parse_args()

    started = time.monotonic()
    result = collect("positions", "financial-snapshot")
    body = result.get("body", {})
    fallback_sources = None
    if result["status"] != "COLLECTED":
        fallback_sources = []
        for endpoint in (
            "account", "positions", "realized-pnl", "fee-summary", "fee-rates"
        ):
            legacy = collect("positions", endpoint)
            fallback_sources.append(legacy)
            if legacy["status"] != "COLLECTED":
                break
        complete = (
            len(fallback_sources) == 5
            and all(item["status"] == "COLLECTED" for item in fallback_sources)
        )
    else:
        complete = valid_financial_snapshot_body(body)

    reconciliation_sources = []
    if complete and result["status"] == "COLLECTED":
        for service, endpoint, cursor_name, size in (
            ("positions", "trades", "offset", 500),
            ("positions", "portfolio-evidence-intervals", "after_cursor", 500),
            ("paper_exchange", "financial-evidence", "after_cursor", 500),
            ("paper_exchange", "match-evidence-ledger", "after_cursor", 500),
        ):
            try:
                if (service, endpoint) == (
                    "paper_exchange", "match-evidence-ledger"
                ):
                    collected_source = collect_match_evidence_ledger()
                else:
                    collected_source = collect_paged_source(
                        service, endpoint, cursor_name, size
                    )
                reconciliation_sources.append(collected_source)
            except Exception as error:
                reconciliation_sources.append({
                    "status": "BLOCKED", "service": service,
                    "endpoint": endpoint, "error": str(error),
                })
                complete = False
        intervals_source = next((
            item for item in reconciliation_sources
            if item.get("service") == "positions"
            and item.get("endpoint") == "portfolio-evidence-intervals"
            and item.get("status") == "COLLECTED"
        ), None)
        if intervals_source is not None:
            try:
                reconciliation_sources.append(
                    collect_market_mark_history(
                        intervals_source["body"].get(
                            "position_symbols",
                            intervals_source["body"].get("intervals"),
                        )
                    )
                )
            except Exception as error:
                reconciliation_sources.append({
                    "status": "BLOCKED",
                    "service": "paper_exchange",
                    "endpoint": "market-mark-evidence",
                    "error": str(error),
                })
                complete = False

    elapsed = time.monotonic() - started

    if fallback_sources is not None:
        sources = [compact(item) for item in fallback_sources]
        data = {
            "status": "COLLECTED" if complete else "BLOCKED",
            "timestamp": now(),
            "collection_seconds": round(elapsed, 3),
            "sources": sources,
            "near_synchronous": complete and elapsed <= 5,
            "atomic_snapshot": False,
            "ledger_snapshot_consistent": False,
            "snapshot_id": None,
            "execution_mode": None,
            "snapshot_consistency": "legacy_separate_endpoints",
            "independent_execution_ledger_reconciled": False,
            "historical_integrity_verified": False,
            "financial_acceptance": "NOT_EVALUATED",
        }
        path = save(data, "financial_snapshot")
        emit({"manifest": path, "result": data})
        return 0 if complete else 1

    data = {
        "status": "COLLECTED" if complete else "BLOCKED",
        "timestamp": now(),
        "collection_seconds": round(elapsed, 3),
        "sources": [compact(result)],
        "execution_reconciliation_sources": [compact(item) for item in reconciliation_sources],
        "near_synchronous": complete,
        "atomic_snapshot": False,
        "ledger_snapshot_consistent": bool(complete),
        "snapshot_id": body.get("snapshot_id"),
        "execution_mode": body.get("execution_mode"),
        "snapshot_consistency": body.get("snapshot_consistency"),
        "market_marks_consistency": body.get("market_marks_consistency"),
        "fx_rates_updated_at_by_currency": body.get("fx_rates_updated_at_by_currency"),
        "ledger_coverage": body.get("ledger_coverage"),
        "independent_execution_ledger_reconciled": False,
        "historical_integrity_verified": False,
        "financial_acceptance": "NOT_EVALUATED"
    }

    path = save(data, "financial_snapshot")
    emit({"manifest": path, "result": data})

    return 0 if complete else 1

if __name__ == "__main__":
    raise SystemExit(main())

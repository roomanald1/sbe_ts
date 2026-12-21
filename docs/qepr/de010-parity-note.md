# DE010 bounded source-event fixture

This fixture pins the first cost-20 `family=all` unified-ledger DE010 row (event `6296`) and the frozen selected-candidate descriptor. The ledger event is research output, not proof of a portfolio-admitted fill or paper execution.

## Source rule and candle provenance

- Candidate descriptor: DOGEUSDT, long, 240m, `dual_SMA20_50`, `original` gate, `signal` exit with `next_open` timestamp convention. The selected descriptor reports a configured horizon of 16 bars.
- `/home/ronnie/qepr/tools/multitimeframe_research.py::signals` defines `dual_SMA20_50` as `SMA20 > SMA50` for long and `<` for short. The dynamic replay admits only a transition where the previous state differs from the current state.
- The 4h bars are reconstructed by the exact research `aggregate(raw_15m, 16)` function from DOGEUSDT's original 15m candle archive. The fixture contains 53 exact aggregate rows around signal/entry/reversal/exit, with the 15m input and both source implementations pinned by SHA-256.
- At aggregate index 6080, the previous state is short (`SMA20=0.14177`, `SMA50=0.141782`) and the completed signal state is long (`SMA20=0.14148`, `SMA50=0.14144199999999998`). Decision/entry boundary is `1650340800000`; the next-open price is `0.1396`.
- The following completed bar reverses short (`SMA20=0.141155`, `SMA50=0.141264`), and the source next-open exit is `1650355200000` at `0.1394`.

The Rust fixture exercises the canonical `SmaCrossover` entry component and `SignalInvalidation` trigger on these same completed bars. It checks the signal is unavailable before its source candle closes and distinguishes the completed-bar exit trigger from the following next-open execution price.

## Limits

This is one candidate/event fixture, not full DE010 history or portfolio-admission parity. The dynamic-exit manifest contains aggregate scenario summaries rather than event-level provenance; event `6296` is matched to source bars by its frozen descriptor, timestamps, and prices. Unified-ledger `hold_bars=16` is the configured candidate horizon, not the observed duration of this signal exit (one 4h bar). The fixture does not establish the candidate's sizing, order behavior, portfolio risk allocation, venue filters, or production fill model. DE010 remains disabled and not execution-ready.

## Six-row ledger reconciliation checkpoint

The existing DOGEUSDT candle archive and research code support a bounded source-to-ledger reconciliation for every DE010 row in `reference_trades.csv` with `family=all,cost_bps=20`. The new `de010_doge_all_ledger_events_cost20.json` fixture pins the same six source files and keeps each event's 4h source window separate.

| Ledger event | Source transition close / next-open entry | First reversal or 16-bar cap | Next-open exit | Source match |
|---|---|---|---|---|
| 6296 | 1650340800000 / 0.1396 | reversal; 1 held bar | 1650355200000 / 0.1394 | yes |
| 6298 | 1652990400000 / 0.0859 | reversal; 3 held bars | 1653033600000 / 0.086 | yes |
| 6367 | 1741060800000 / 0.19127 | reversal; 13 held bars | 1741248000000 / 0.20873 | yes |
| 6386 | 1765540800000 / 0.14109 | reversal; 3 held bars | 1765584000000 / 0.13692 | yes |
| 6401 | 1781251200000 / 0.08596 | no reversal; 16-bar cap | 1781481600000 / 0.08889 | yes |
| 6411 | 1792684800000 / 0.07922 | reversal; 12 held bars | 1792857600000 / 0.07569 | yes |

Every window also has 200 contiguous prior 4h bars and complete 16-bar future support required by the research replay's event eligibility checks. For all six, decision/entry is the completed source signal bar's close / following bar's open; the event-level next-open entry and exit prices equal the exact aggregate OHLC values. Ledger `hold_bars=16` is the configured research horizon; realized holds are listed above.

This reconciles the six cost-20 unified-ledger rows to same-input source-local rules and prices. It does **not** establish equality with the complete dynamic-exit source event set or actual portfolio-admitted trades: `dynamic-exit-v1/manifest.json` and the report/scenario output contain aggregate summaries, not the missing per-event event export. To establish exhaustive source-event reconciliation, the minimum additional evidence is a hash-pinned source-generated event CSV containing each DE010 signal index/time, entry and exit index/time/price, and exit reason from the exact run represented by `dynamic-exit-v1/manifest.json`. The candidate remains disabled and execution-incomplete.

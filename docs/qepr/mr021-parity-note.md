# MR021 source-event fixture

The bounded fixture `mr021_xrp_4h_event_4128.json` reconstructs the exact 4h source candles for the ten-symbol market-regime universe from the hashed 15m research inputs. It pins the first XRP Donchian20 transition at ledger event 4128, verifies the synchronized SMA200 breadth gate (8/10 symbols above their SMA200, strictly greater than 0.7), and checks the fixed-16 close trigger against the separate next-open entry and exit prices.

This is a focused source-event fixture, not full-history signal parity or unified portfolio-ledger reconciliation. The frozen ledger event is evidence for the source opportunity and its timing; this test does not imply portfolio admission at another cost/admission stage. All configs remain disabled.

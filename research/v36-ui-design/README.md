# V36 UI design references

These two supplied archives are immutable design handoffs. The screenshots and HTML are illustrative mockups, not live-system evidence.

## Normative V36 UI success definition

[V36_Dashboard_Widgets_Final_Design.zip](./V36_Dashboard_Widgets_Final_Design.zip) is the overall V36 UI success definition. It specifies the four dashboard widget areas—AutoTrader, Learning, Scout, and Strategy—plus their routes/interactions, cross-widget navigation, truthfulness and safety behavior, implementation constraints, and acceptance scenarios. Do not implement Insights or System Health from older mockups.

The dashboard handoff requires truthful requested/acknowledged/effective states; versioned Learning evidence and promotions; unique Scout candidate semantics and causal drilldown; Strategy performance reconciled to canonical fills, fees, exits, and valid denominators; lazy, bounded data loading; explicit unavailable/incomplete/unknown states; keyboard and responsive accessibility; focused tests, typecheck, diff-check, and controlled paper-runtime checks. It forbids fabricated values, synthetic decision traces, live-money activation, duplicate analytics/persistence services, and treating mockup figures as evidence.

## Decision Funnel detail

[V36_Decision_Funnel_Design_Handoff.zip](./V36_Decision_Funnel_Design_Handoff.zip) is the companion, authoritative detailed design for the Decision Funnel and inspector. It defines Overview, Rejections, Inspector checks/timeline/market/evidence, and Performance; canonical decision and execution identities; exact paginated rule/rejection drilldown; unique-opportunity counting; URL/filter preservation; on-demand Market and Performance loading; and accurate accepted/submitted/filled/open/closed lifecycle distinctions.

The Funnel package complements rather than replaces the dashboard package. Where the Funnel provides detail for that widget, apply it alongside the overall V36 UI success definition above. Values in both archives remain illustrative.

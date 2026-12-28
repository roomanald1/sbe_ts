# Trading dashboard layout review

## Baseline visual audit

| Route | Baseline defects observed |
|---|---|
| Overview | Heading could expand vertically with operator content; primary panel used only the 8/12 grid track, leaving unused right-side space. |
| Decision Funnel | Route-specific title placement differed from every other screen; primary content began at the top edge without shared title spacing. |
| Market & Insights | Multi-panel layout inherited narrow 8/12 sizing and inconsistent gaps; headings and panel widths did not follow the shared page rhythm. |
| Strategies & QEPR | Heading/panel spacing differed from other routes and content sizing relied on the generic panel grid. |
| Trading & Portfolio | Large vertically distributed heading area pushed content down; panels were narrow relative to available width. |
| Capital Allocation | Large unexplained vertical gap separated title from allocation; panel was narrow, metric typography was small, and summary blocks did not use a consistent grid. |
| Orders & Positions | Route-specific panel/top spacing differed; dense data needed consistent table sizing and scroll containment. |
| Trade History | Large flexible heading area and narrow primary panel reduced usable data space. |
| Learning | Heading consumed excess vertical space before content; screen did not share the common title/content rhythm. |
| Scouts | Large flexible heading area pushed useful content down; table density and panel sizing needed the common rules. |

## Changes made

- Added shared shell, typography, padding, grid, table-row, control and content-width tokens in `src/typescript/workspace/apps/react-app/src/styles/single_screen_shell.css`.
- Kept the page title intrinsic-height and top-aligned; standardized title/subtitle stacking and removed the Decision Funnel topbar-only title special case.
- Made single-primary-panel routes fill the available content width, while retaining multi-panel grid behavior and adding a narrow-width one-column breakpoint.
- Added consistent panel padding, readable body/table typography, tabular financial numerals, numeric alignment, table overflow handling and responsive controls.
- Increased Capital Allocation summary/card/label/value sizing, made its five metrics align in a responsive grid, expanded its table minimum width with horizontal scrolling, and aligned numeric columns in `src/typescript/workspace/apps/react-app/src/styles/autotrader.css`.

## Visual evidence

- `before/` contains baseline screenshots for every route at 1920x1080; Overview and Decision Funnel also have 2560x1440 captures. Narrow-browser baselines are in `before/*-1024x768.jpg`.
- `after/` contains source-preview screenshots for all ten routes. The screenshot file dimensions are 1920x1080; the integrated browser's CSS viewport is 1024x768 (device-scaled screenshot), so these are narrow-layout captures, not 1920-CSS-pixel desktop captures.
- The browser adapter reset `page.setViewportSize` to 1024x768. Current geometry was measured at this viewport: all routes share heading origin y=81 and panel origin y=161, and document scroll width equals viewport width (1024px). The Capital Allocation panel fills its content track and the summary is immediately below the title.
- The dev preview's upstream UI APIs returned intermittent 502/empty responses. Screenshots preserve the resulting real loading/unavailable states; this did not prevent layout inspection.

## Remaining visual validation

- Capture source-preview screenshots at true 1920x1080 and 2560x1440 CSS viewports when a browser session with those viewport dimensions is available. The existing 1920/2560 files are baseline-only.
- The current frontend suite has one failure in `AutoTraderControls.test.ts`: its selector regex requires a single literal space between selector components, while the existing equivalent selector in `autotrader.css` is formatted across lines. The other 373 tests passed. Do not treat that unrelated formatting assertion as a layout regression.

## Validation

- `npm run build`: passed (Vite emitted its existing large-chunk advisory).
- `npm test`: 373 passed, 1 failed (CSS selector-format assertion described above).
- `just diff-check`: passed.

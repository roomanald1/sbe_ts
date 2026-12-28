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
- Normalized the existing AutoTrader promotion-approval selector formatting so its pre-existing selector assertion matches; selector behavior is unchanged.
- Increased Capital Allocation summary/card/label/value sizing, made its five metrics align in a responsive grid, expanded its table minimum width with horizontal scrolling, and aligned numeric columns in `src/typescript/workspace/apps/react-app/src/styles/autotrader.css`.

## Visual evidence

- `before/` contains baseline screenshots for every route at 1920x1080; Overview and Decision Funnel also have 2560x1440 captures. Narrow-browser baselines are in `before/*-1024x768.jpg`.
- `after/` contains deployed-app screenshots for all ten routes at both 1920x1080 and 2560x1440. Source-preview narrow captures for all ten routes are in `after/*-1024x768.jpg`.
- Desktop viewport measurements on Capital Allocation: at 1920x1080 the title begins at (280,96), the panel at (280,183) with width 1583, and document overflow is 0; at 2560x1440 the captured route uses the full desktop viewport. Narrow source-preview measurements across all ten routes share heading origin y=81 and panel origin y=161, with document scroll width equal to viewport width (1024px). Capital Allocation fills its content track and the summary appears immediately below the title.
- The dev preview's upstream UI APIs returned intermittent 502/empty responses. Screenshots preserve the resulting real loading/unavailable states; this did not prevent layout inspection.

## Remaining visual validation

- Before screenshots at 2560x1440 exist only for Overview and Decision Funnel; all ten routes have before screenshots at 1920x1080 and after screenshots at both desktop sizes.
- No Playwright test dependency or browser-test harness exists in the React app; the visual regression evidence is the deployed-browser screenshot set plus measured route geometry at 1024x768, 1920x1080 and 2560x1440.

## Validation

- `npm run build`: passed (Vite emitted its existing large-chunk advisory).
- `npm test`: 375 passed.
- `just diff-check`: passed.

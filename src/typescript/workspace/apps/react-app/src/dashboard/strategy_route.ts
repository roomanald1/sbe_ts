import type { DashboardScreenTheme } from './screen_visual_theme';

export function dashboardScreenUrl(
  currentHref: string,
  theme: DashboardScreenTheme,
): URL {
  const url = new URL(currentHref);
  url.searchParams.set('screen', theme);
  if (theme !== 'decisions') {
    url.searchParams.delete('source');
    url.searchParams.delete('strategy');
  }
  return url;
}

export function decisionStrategyUrl(
  currentHref: string,
  selection: string,
): URL {
  const url = new URL(currentHref);
  url.searchParams.set('screen', 'decisions');
  const [source, ...identityParts] = selection.split(':');
  const identity = identityParts.join(':');
  if (source === 'live' && identity === '*') {
    url.searchParams.set('source', 'live');
    url.searchParams.delete('strategy');
  } else if (identity) {
    url.searchParams.set('source', source === 'qepr' ? 'qepr' : 'live');
    url.searchParams.set('strategy', identity);
  } else {
    url.searchParams.delete('source');
    url.searchParams.delete('strategy');
  }
  return url;
}

export function decisionStrategySelection(search: string): string {
  const params = new URLSearchParams(search);
  const strategy = params.get('strategy');
  const source = params.get('source');
  if (strategy) return `${source === 'qepr' ? 'qepr' : 'live'}:${strategy}`;
  return source === 'live' ? 'live:*' : '';
}

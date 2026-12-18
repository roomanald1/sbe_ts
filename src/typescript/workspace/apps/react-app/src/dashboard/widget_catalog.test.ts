import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  DASHBOARD_WIDGET_GROUPS,
  DASHBOARD_WIDGET_TYPES,
  RENDERABLE_DASHBOARD_WIDGET_TYPES,
  WIDGET_LABELS,
} from './widget_catalog';

describe('dashboard Add Widget catalog', () => {
  it('lists every renderable widget exactly once with a label', () => {
    const menuTypes = DASHBOARD_WIDGET_GROUPS.flatMap((group) => group.types);

    assert.deepEqual(
      [...menuTypes].sort(),
      [...RENDERABLE_DASHBOARD_WIDGET_TYPES].sort(),
    );
    assert.equal(new Set(menuTypes).size, menuTypes.length);

    for (const type of RENDERABLE_DASHBOARD_WIDGET_TYPES) {
      assert.ok(DASHBOARD_WIDGET_TYPES.includes(type));
      assert.ok(WIDGET_LABELS[type].trim().length > 0);
    }
  });
});

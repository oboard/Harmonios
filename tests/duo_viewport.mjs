// Run with node --experimental-strip-types --test tests/duo_viewport.mjs (Node 22.6+).
import assert from 'node:assert/strict';
import test from 'node:test';
import { fitDuoWindow, fitsBootPanel } from '../harmonios/src/main/ets/model/DuoViewport.ts';

test('only the foldable HOP-AL00 uses the stable guest panel', () => {
  assert.equal(fitsBootPanel('HOP-AL00 ', true), true);
  assert.equal(fitsBootPanel('HOP-AL00', false), false);
  assert.equal(fitsBootPanel('MRT-AL10', true), false);
  assert.equal(fitsBootPanel('HOP-AL00X', true), false);
});

const outer = [1398, 2034];
const inner = [2853, 2007];
const portrait = [1264, 1848];
const wide = [1848, 1264];
const expanded = [1828, 2584];
const sequence = [portrait, expanded, [800, 1200], [1200, 1200], wide, [740.5, 515.75], portrait];

test('expanded boot keeps the full portrait panel centered', () => {
  const view = fitDuoWindow(...expanded, ...outer, false);
  assert.equal(Math.round(view.height), expanded[1]);
  assert.equal(Math.round(view.width), Math.round(expanded[1] * outer[0] / outer[1]));
  assert.ok((expanded[0] - view.width) / 2 < 30);
});

for (const panel of [outer, inner]) {
  for (const landscape of [false, true]) {
    test(`keep ${panel} in ${landscape ? "landscape" : "portrait"} across resizes`, () => {
      const views = sequence.map(([width, height]) => {
        const view = fitDuoWindow(width, height, ...panel, landscape);
        assert.ok(view.scale > 0 && Number.isFinite(view.scale));
        assert.ok(view.width <= width + 1e-6 && view.height <= height + 1e-6);
        assert.ok(Math.min(width - view.width, height - view.height) < 1e-6);
        assert.equal(view.width > view.height, landscape);
        const expected = Math.max(...panel) / Math.min(...panel);
        assert.ok(Math.abs(view.width / view.height - (landscape ? expected : 1 / expected)) < 1e-6);
        return view;
      });
      assert.deepEqual(views[0], views.at(-1));
    });
  }
}

test('rotation swaps the drawable dimensions without switching guest panels', () => {
  const a = fitDuoWindow(...portrait, ...outer, false);
  const b = fitDuoWindow(...wide, ...outer, true);
  assert.deepEqual([a.width, a.height], [b.height, b.width]);
});

test('guest WebView coordinates map to the same content edges after a resize', () => {
  for (const [w, h] of sequence) {
    for (const panel of [outer, inner]) {
      const landscape = panel === inner;
      const view = fitDuoWindow(w, h, ...panel, landscape);
      const x = (w - view.width) / 2;
      const y = (h - view.height) / 2;
      const right = x + panel[0] / 3 * view.scale;
      const bottom = y + panel[1] / 3 * view.scale;
      assert.ok(Math.abs(right - (w - x)) < 1e-6);
      assert.ok(Math.abs(bottom - (h - y)) < 1e-6);
    }
  }
});

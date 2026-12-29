import assert from 'node:assert/strict';
import { readdir, readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import test from 'node:test';
import ts from 'typescript';

// Match each primitive to its implementation. Specialized geometry (the
// recorder, charts, search, etc.) must not need page-level exceptions.
const owners = new Map([
  ['button', ['SurfaceButton', 'Switch', 'Tabs']],
  ['input', ['EmbeddedInput', 'Slider', 'TextInput', 'ChoiceInput', 'SegmentedOptions']],
  ['select', ['Select']],
  ['textarea', ['TextArea']],
  ['dialog', ['Dialog']],
  ['summary', ['DisclosureSummary']],
  ['role=tab', ['Tabs']],
  ['role=tablist', ['Tabs']],
  ['role=tabpanel', ['TabPanel']],
  ['role=switch', ['Switch']],
  ['role=button', []],
  ['role=slider', []],
]);

test('pages, drawers and portals use shared controls without per-page exceptions', async () => {
  const src = resolve(import.meta.dirname, '../src');
  const misses = [];
  for (const file of await readdir(src, { recursive: true })) {
    if (!file.endsWith('.tsx')) continue;
    const doc = ts.createSourceFile(file, await readFile(resolve(src, file), 'utf8'), ts.ScriptTarget.Latest, true);
    function visit(node) {
      if (ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) {
        const tag = node.tagName.getText(doc);
        const role = node.attributes.properties.find(p => ts.isJsxAttribute(p) && p.name.text === 'role')?.initializer;
        const controls = [tag];
        if (role && ts.isStringLiteral(role)) controls.push('role=' + role.text);
        for (const control of controls) {
          if (!owners.has(control)) continue;
          const owner = ts.findAncestor(node, ts.isFunctionDeclaration)?.name?.text;
          if (file === 'Controls.tsx' && owners.get(control).includes(owner)) continue;
          const { line } = doc.getLineAndCharacterOfPosition(node.getStart(doc));
          misses.push(`${file}:${line + 1} use a shared control instead of ${control}`);
        }
      }
      ts.forEachChild(node, visit);
    }
    visit(doc);
  }
  assert.deepEqual(misses, []);
});

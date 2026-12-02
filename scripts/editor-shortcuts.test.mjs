import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';

const page = readFileSync(new URL('../src/editor.html', import.meta.url), 'utf8');
const script = page.match(/<script nonce="__NONCE__">([\s\S]*?)<\/script>/)[1];

test('the composer requires the configured modifiers before requesting send', () => {
  const editor = new EventTarget();
  const document = new EventTarget();
  document.getElementById = id => id === 'editor' ? editor : new EventTarget();
  const messages = [];
  const window = { ipc: { postMessage: value => messages.push(JSON.parse(value)) } };
  runInNewContext(script, { document, window });
  assert.deepEqual(messages.splice(0), [{ t: 'ready' }]);

  for (const platform of ['win', 'cmd', 'super']) {
    window.nimbra.keys({ send: [platform + '-enter', 'ctrl-enter'] });
    for (const [metaKey, ctrlKey, shiftKey, shouldSend] of [
      [false, false, false, false],
      [true, false, false, true],
      [false, true, false, true],
      [true, true, false, false],
      [false, true, true, false],
    ]) {
      const event = new Event('keydown', { cancelable: true });
      Object.assign(event, { key: 'Enter', code: 'Enter', metaKey, ctrlKey, shiftKey, altKey: false });
      editor.dispatchEvent(event);
      assert.equal(event.defaultPrevented, shouldSend);
      assert.deepEqual(messages.splice(0), shouldSend ? [{ t: 'key', k: 'send' }] : []);
    }
  }
});

'use strict';

const { compress } = require('../middleout');

module.exports = async function apiCheck(page, url) {
  await page.goto(new URL('style.css', url).href);
  const text = 'Standalone MiddleOut\n'.repeat(500);
  const legacy = Array.from(compress(Buffer.from(text), { blockSize: 2048 }));
  await page.evaluate(async ({ text, legacy }) => {
    const { MiddleOut } = await import('./middleout.js');
    const check = (ok, label) => { if (!ok) throw Error(label); };
    const rejected = async (promise, label) => {
      try { await promise; } catch { return; }
      throw Error('Expected rejection for ' + label);
    };
    const first = new MiddleOut();
    const v1 = new File([new Uint8Array(legacy)], 'legacy.mo');
    check((await first.inspect(v1)).original === text.length, 'legacy length');
    check(await (await first.restore(v1)).text() === text, 'legacy restore');
    const source = new File([text], 'x'.repeat(255));
    const v2 = await first.pack(source);
    const other = new MiddleOut();
    try {
      const small = await other.pack(new File([], 'empty'));
      check((await other.restore(small)).size === 0, 'empty');
      const fragment = await other.read(v2, 9876, 320);
      check(new TextDecoder().decode(fragment) === text.slice(9876, 10196), 'v2 range');
      await rejected(other.read(v2, 0, 1048577), 'oversized range');
      await rejected(other.restore(new File([v2.slice(0, -1)], 'short.mo')), 'truncation');
      const bad = new Uint8Array(await v2.arrayBuffer());
      bad[bad.length - 1] ^= 1;
      await rejected(other.restore(new File([bad], 'bad.mo')), 'bad checksum');
      check(await (await other.restore(v2)).text() === text, 'recovery after errors');
      const legacyPair = Uint8Array.from(atob('TU9VVANSR0ICAAAAAgAAAAoAAAABAAAAAQAAAAAAAAA0AAAAAAAAAF4AAAAAAAAAyRlT8wAMAAAAgcqhqAABAgMEBQYHCAkKCwAMAAAAIcChXwwNDg8QERITFBUWFw=='), c => c.charCodeAt(0));
      const v3 = new File([legacyPair], 'old.mo');
      const pair3 = await other.frame(v3, 0);
      check(pair3.length === 24 && pair3.every((b, i) => i === b), 'legacy stereo');
      const video = { width: 16, height: 8, fps: 10, fullSearch: true };
      const rgb = Uint8Array.from({ length: 16 * 8 * 6 * 7 }, (_, i) => (i * 31 + (i >> 7)) & 255);
      const v4 = await first.pack(new File([rgb], 'pairs.rgb'), { video });
      check(new Uint8Array(await v4.slice(4, 5).arrayBuffer())[0] === 4, 'v4 version');
      const info = await other.inspect(v4);
      check(info.kind === 'stereo' && info.frames === 7, 'stereo metadata');
      for (const index of [6, 2, 0]) {
        const pair = await other.frame(v4, index);
        check(pair.length === 768 && pair.every((b, i) => rgb[768 * index + i] === b), 'stereo seek');
      }
      await rejected(other.frame(v4, 7), 'out-of-bounds frame');
      const restored = new Uint8Array(await (await other.restore(v4)).arrayBuffer());
      check(restored.length === rgb.length && restored.every((b, i) => rgb[i] === b), 'stereo restore');
    } finally {
      first.close();
      other.close();
    }
    await rejected(first.inspect(v1), 'closed worker');
  }, { text, legacy });
  console.log('Standalone worker API passed for v1 through v4');
};

'use strict';

const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { createInterface } = require('node:readline');
const path = require('node:path');
const { chromium } = require('playwright-core');

async function directChecks() {
  const { MiddleOut } = await import('./middleout.js');
  const codec = new MiddleOut();
  const root = await navigator.storage.getDirectory();
  const target = name => root.getFileHandle(name, { create: true });
  const video = { width: 192, height: 144, fps: 10 };
  const rgb = new Uint8Array(video.width * video.height * 6 * 6);
  let seed = 123;
  for (let i = 0; i < rgb.length; i++) {
    seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5;
    rgb[i] = seed;
  }
  const source = new File([rgb], 'input.rgb');
  const writes = [];
  let pending = 0, peak = 0;
  const proto = FileSystemWritableFileStream.prototype;
  const write = proto.write;
  proto.write = async function (chunk) {
    peak = Math.max(peak, ++pending);
    writes.push([chunk.position, chunk.data.byteLength]);
    await new Promise(resolve => setTimeout(resolve, 10));
    try { return await write.call(this, chunk); }
    finally { pending--; }
  };
  try {
    const packed = await codec.pack(source, { video, destination: await target('archive.mo') });
    const bytes = new Uint8Array(await packed.arrayBuffer());
    const log = writes.splice(0);
    const destination = await target('existing.rgb');
    const restored = await codec.restore(packed, { destination });
    const matches = async file => file.size === rgb.length &&
      new Uint8Array(await file.arrayBuffer()).every((byte, i) => byte === rgb[i]);
    if (!await matches(restored)) throw Error('Direct restore differs');
    writes.length = 0;
    bytes[bytes.length - 1] ^= 1;
    let error;
    try { await codec.restore(new File([bytes], 'bad.mo'), { destination }); }
    catch (e) { error = e.message; }
    if (!error || !writes.length || !await matches(await destination.getFile())) {
      throw Error('Corruption must abort after partial writes and preserve the destination');
    }
    const transfer = new DataTransfer();
    transfer.items.add(source);
    window.dispatchEvent(new DragEvent('drop', { dataTransfer: transfer }));
    return { video, log, peak, error, version: bytes[4], size: bytes.length };
  } finally {
    proto.write = write;
    codec.close();
  }
}

async function check(page, url) {
  await page.goto(url);
  await page.waitForFunction(() => !!navigator.serviceWorker.controller);
  await page.context().setOffline(true);
  assert((await page.reload()).fromServiceWorker());
  const result = await page.evaluate(directChecks);
  assert.equal(result.version, 4);
  assert.equal(result.peak, 1);
  assert.match(result.error, /checksum/i);
  const [header, length] = result.log.pop();
  assert.equal(header, 0);
  assert(result.log.length > 1);
  let offset = length;
  for (const [position, count] of result.log) {
    assert.equal(position, offset);
    offset += count;
  }
  assert.equal(offset, result.size);
  console.log('Direct v4 writes and corruption recovery passed', result);

  await page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const target = await root.getFileHandle('existing.rgb');
    window.showSaveFilePicker = async () => target;
    const proto = FileSystemWritableFileStream.prototype;
    const abort = proto.abort;
    proto.abort = async function () {
      proto.abort = abort;
      await abort.call(this);
      window.aborted = true;
    };
    const write = proto.write;
    proto.write = async function (chunk) {
      proto.write = write;
      await write.call(this, chunk);
      await new Promise(resolve => { window.resumeWrite = resolve; });
    };
  });
  await page.check('#stereo');
  for (const [key, value] of Object.entries(result.video)) await page.fill('#' + key, String(value));
  await page.check('#direct');
  await page.click('#pack');
  await page.waitForFunction(() => !!window.resumeWrite);
  await page.click('#cancel');
  await page.evaluate(() => window.resumeWrite());
  await page.waitForFunction(() => window.aborted && document.querySelector('#status').textContent === 'Cancelled');
  assert.equal(await page.locator('#save').getAttribute('href'), null);
  await page.uncheck('#direct');
  const cdp = await page.context().newCDPSession(page);
  const origin = new URL(url).origin;
  await cdp.send('Storage.overrideQuotaForOrigin', { origin, quotaSize: 100 });
  await page.click('#pack');
  await page.waitForFunction(() => document.querySelector('#error').textContent || !!document.querySelector('#save[href]'));
  assert.match(await page.innerText('#error'), /insufficient/i);
  assert.equal(await page.locator('#save').getAttribute('href'), null);
  await cdp.send('Storage.overrideQuotaForOrigin', { origin });
  await page.click('#pack');
  await page.waitForSelector('#save[href]');
  assert(await page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const file = await (await root.getFileHandle('archive.mo')).getFile();
    const expected = new Uint8Array(await file.arrayBuffer());
    const actual = new Uint8Array(await (await fetch(document.querySelector('#save').href)).arrayBuffer());
    return expected.length === actual.length && actual.every((b, i) => b === expected[i]);
  }));
  console.log('Cancel, OPFS quota rejection and retry passed offline');
}

async function main() {
  const timeout = 180000;
  const executablePath = process.env.CHROME_BIN || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
  const server = spawn('python3', ['scripts/test-https.py'], { cwd: path.resolve(__dirname, '..') });
  let browser, timer;
  try {
    const lines = createInterface({ input: server.stdout });
    const first = await lines[Symbol.asyncIterator]().next();
    if (!first.value) throw Error('Local HTTPS test server failed to start');
    const [url, pin] = first.value.split(' ');
    browser = await chromium.launch({ executablePath, timeout, args: ['--ignore-certificate-errors-spki-list=' + pin] });
    console.log('Chrome', browser.version());
    const page = await browser.newPage();
    page.setDefaultTimeout(timeout);
    await Promise.race([check(page, url), new Promise((_, reject) => {
      timer = setTimeout(() => reject(Error('Output checks timed out')), timeout * 2);
    })]);
  } finally {
    clearTimeout(timer);
    server.kill();
    await browser?.close();
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; });

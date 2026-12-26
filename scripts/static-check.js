'use strict';

const assert = require('assert').strict;
const fs = require('fs');
const path = require('path');
const { spawn, spawnSync } = require('child_process');
const { once } = require('events');
const { chromium } = require('playwright-core');
const { verifyStereo } = require('./browser-check');

const [, , address, input, dir, mode, native] = process.argv;
let server;
async function serve() {
  if (address !== '--local') return [address, process.env.TEST_SPKI];
  server = spawn('python3', [path.join(__dirname, 'test-https.py')], {stdio: ['ignore','pipe','inherit']});
  const lines = require('readline').createInterface({input: server.stdout});
  for await (const line of lines) return line.split(' ');
  throw Error('Unable to start the HTTPS test fixture');
}
const log = (...args) => console.log(new Date().toISOString(), ...args);
const size = file => fs.statSync(file).size;
const output = name => path.resolve(dir, name);
const screenshot = (page, name) => page.screenshot({ path: output(name + '.png'), fullPage: true });
const mediaTypes = ['.wav', '.mp3', '.mp4', '.webm'];

async function offline(page) {
  await page.waitForFunction(async () => !!(await navigator.serviceWorker.ready).active);
  if (!await page.evaluate(() => !!navigator.serviceWorker.controller)) await page.reload();
  if (server) {
    const exited = once(server, 'exit');
    server.kill();
    await exited;
    server = null;
    log('Stopped the static HTTPS server');
  }
  await page.context().setOffline(true);
  const response = await page.reload();
  assert(response.fromServiceWorker(), 'offline reload did not come from service worker');
  assert(await page.evaluate(() => !navigator.onLine && !!navigator.serviceWorker.controller));
  log('Offline service worker reload passed');
}

async function selectFile(page, filename, drop) {
  if (!drop) return page.locator('#file').setInputFiles(filename);
  const input = await page.evaluateHandle(() => {
    const element = document.createElement('input');
    element.type = 'file';
    element.hidden = true;
    document.body.append(element);
    return element;
  });
  await input.setInputFiles(filename);
  const dataTransfer = await input.evaluateHandle(element => {
    const transfer = new DataTransfer();
    transfer.items.add(element.files[0]);
    element.remove();
    return transfer;
  });
  await input.dispose();
  try {
    const target = page.locator('.drop');
    for (const type of ['dragenter', 'dragover', 'drop']) await target.dispatchEvent(type, { dataTransfer });
    assert.equal(await page.locator('#name').textContent(), path.basename(filename));
    log('Dropped', path.basename(filename));
  } finally { await dataTransfer.dispose(); }
}

async function download(page, action, destination) {
  assert(!fs.existsSync(destination), `Choose a fresh output directory, ${destination} exists`);
  log(action, destination);
  await page.locator('#' + action).click();
  const timer = setInterval(async () => {
    const status = await page.locator('#status').innerText({ timeout: 3000 }).catch(() => 'working');
    log(action, status);
  }, 15000);
  try {
    await page.waitForFunction(() => {
      const error = document.querySelector('#error');
      if (error?.offsetWidth && error.textContent.trim()) throw Error(error.textContent);
      return document.querySelector('#save[href]')?.offsetWidth > 0;
    }, null, { polling: 250, timeout: 12 * 3600 * 1000 });
    const [file] = await Promise.all([
      page.waitForEvent('download'), page.locator('#save').click(),
    ]);
    await file.saveAs(destination);
    await file.delete();
    log('Downloaded', file.suggestedFilename(), size(destination), 'bytes');
  } finally { clearInterval(timer); }
}

async function mediaControls(page, name) {
  const media = page.locator('#media');
  await media.waitFor({ state: 'visible' });
  await page.waitForFunction(() => {
    const m = document.querySelector('#media');
    if (m.error) throw Error(m.error.message);
    return m.controls && m.readyState >= 1 && Number.isFinite(m.duration) && m.duration > 0;
  });
  await media.press('Space');
  await page.waitForFunction(() => {
    const m = document.querySelector('#media');
    return !m.paused && m.currentTime > Math.min(0.2, m.duration / 4);
  });
  await media.press('Space');
  await page.waitForFunction(() => document.querySelector('#media').paused);
  const paused = await media.evaluate(m => m.currentTime);
  await page.waitForTimeout(300);
  assert.equal(await media.evaluate(m => m.currentTime), paused);
  let position = paused;
  for (let i = 0; i < 256 && position - paused < 2; i++) {
    await media.press('ArrowRight');
    await page.waitForFunction(time => {
      const m = document.querySelector('#media');
      if (m.error) throw Error(m.error.message);
      return m.paused && !m.seeking && m.currentTime > time && m.readyState >= 2;
    }, position, { timeout: 15000 });
    position = await media.evaluate(m => m.currentTime);
  }
  assert(position - paused >= 2, 'expected a seek of at least two seconds');
  const result = await media.evaluate(m => ({
    duration: m.duration, afterSeek: m.currentTime, width: m.videoWidth, height: m.videoHeight,
  }));
  if (/\.(mp4|webm)$/i.test(name)) assert(result.width > 0 && result.height > 0);
  await screenshot(page, name);
  log(name, 'played, paused at', paused, 'and sought to', result.afterSeek);
  return { paused, seekSeconds: result.afterSeek - paused, ...result };
}

async function exercise(page, name, manifest, result) {
  const source = path.resolve(input, name);
  const archive = native ? path.resolve(native) : output(manifest ? 'stereo.mo' : name + '.mo');
  const restored = output(manifest ? 'restored.rgb' : 'restored-' + name);
  const file = page.locator('#file');
  const drop = !!manifest || /\.wav$/i.test(name);
  result.name = name;
  result.selection = drop ? 'drop' : 'picker';
  if (!native) {
    result.originalBytes = size(source);
    if (manifest) assert.equal(result.originalBytes, manifest.original);
    await selectFile(page, source, drop);
    if (manifest) {
      await page.locator('#stereo').check();
      for (const key of ['width', 'height', 'fps']) await page.locator('#' + key).fill(String(manifest[key]));
    }
    await download(page, 'pack', archive);
    result.wasmPackBytes = await page.evaluate(() => window.__middleoutMemory);
    result.display = await page.locator('#original, #archive, #change').allTextContents();
    assert.equal(result.display.length, 3);
    await screenshot(page, 'packed-' + name);
    await page.reload();
    assert.equal(await file.evaluate(element => element.files.length), 0);
  }
  result.archiveBytes = size(archive);
  if (result.originalBytes === 0) {
    assert.equal(result.display[2], '+' + result.archiveBytes.toLocaleString('en-US') + ' bytes');
  }
  if (!native) {
    assert.equal(result.display[0], result.originalBytes.toLocaleString('en-US') + ' bytes');
    assert.equal(result.display[1], result.archiveBytes.toLocaleString('en-US') + ' bytes');
  }
  log('Opening archive alone', archive, result.archiveBytes);
  await selectFile(page, archive, drop);
  try {
    if (manifest) await verifyStereo(page, manifest, dir, result);
    else if (mediaTypes.includes(path.extname(name).toLowerCase())) result.playback = await mediaControls(page, name);
    else if (name === 'invalid-media') {
      await page.locator('#playbackError').filter({hasText: 'Playback unavailable'}).waitFor({timeout: 15000});
      assert(await page.locator('#restore').isEnabled());
      result.playbackFailureHandled = true;
    }
  } catch (error) {
    result.playbackError = error.message;
    log(name, 'playback failed', error.message);
    await screenshot(page, 'playback-failure-' + name).catch(() => {});
  }
  if (!native) {
    await download(page, 'restore', restored);
    result.restoredBytes = size(restored);
    result.wasmRestoreBytes = await page.evaluate(() => window.__middleoutMemory);
    const cmp = spawnSync('cmp', [source, restored], { encoding: 'utf8' });
    result.cmp = cmp.status;
    log(name, 'cmp exit status =', cmp.status);
    if (cmp.error) throw cmp.error;
    assert.equal(cmp.status, 0, cmp.stderr || cmp.stdout);
    if (!manifest) fs.unlinkSync(restored);
  }
}

async function main() {
  if (!['stereo', 'playback-only', 'smoke'].includes(mode) || (mode === 'playback-only') !== !!native) {
    throw Error('usage: node scripts/static-check.js URL INPUT_DIR OUTPUT_DIR stereo|smoke|playback-only [ARCHIVE.mo]');
  }
  fs.mkdirSync(dir, { recursive: true });
  const manifest = mode === 'smoke' ? null : JSON.parse(fs.readFileSync(path.join(input, 'manifest.json')));
  let files = ['stereo.rgb'];
  if (!manifest) {
    files = fs.readdirSync(input, { withFileTypes: true })
      .filter(f => f.isFile() && !f.name.startsWith('.') && !f.name.endsWith('.mo')).map(f => f.name).sort();
    const types = files.map(f => path.extname(f).toLowerCase());
    for (const ext of mediaTypes) assert(types.includes(ext), 'missing fixture ' + ext);
    assert(files.some(f => size(path.join(input, f)) === 0), 'missing empty fixture');
    assert(files.some((f, i) => !mediaTypes.includes(types[i]) && size(path.join(input, f)) > 0), 'missing binary fixture');
    assert(files.includes('audio24.wav'), 'missing 24-bit stereo fixture from scripts/media-fixtures.sh');
  }
  const executablePath = process.env.CHROME_BIN || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
  const [url, pin] = await serve();
  const context = await chromium.launchPersistentContext('', {
    executablePath, headless: true, acceptDownloads: true, viewport: { width: 1600, height: 980 },
    args: pin && new URL(url).hostname === '127.0.0.1'
      ? ['--ignore-certificate-errors-spki-list=' + pin, '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1'] : [],
  });
  const evidence = { url, mode, executablePath, version: context.browser().version(), headless: true, files: [], errors: [] };
  log('Browser', JSON.stringify(evidence));
  const page = context.pages()[0];
  page.setDefaultTimeout(120000);
  page.on('pageerror', e => { log('Page error', e.message); evidence.errors.push(e.message); });
  const save = () => fs.writeFileSync(output('static-check.json'), JSON.stringify(evidence, null, 2) + '\n');
  try {
    if (mode === 'smoke') {
      await require('./api-check')(page, url);
      evidence.standaloneApi = true;
    }
    await page.goto(url);
    evidence.storage = await page.evaluate(() => navigator.storage.estimate());
    log('Local storage', JSON.stringify(evidence.storage));
    if (mode !== 'stereo' || process.env.TEST_OFFLINE === '1') {
      await offline(page);
      evidence.offline = true;
    }
    if (process.env.MIDDLEOUT_DIST) {
      const wasm = path.join(process.env.MIDDLEOUT_DIST, 'middleout.wasm');
      const expected = require('crypto').createHash('sha256').update(fs.readFileSync(wasm)).digest('hex');
      evidence.wasmSHA256 = await page.evaluate(async () => {
        const bytes = await (await fetch('./middleout.wasm')).arrayBuffer();
        const digest = await crypto.subtle.digest('SHA-256', bytes);
        return Array.from(new Uint8Array(digest), x => x.toString(16).padStart(2, '0')).join('');
      });
      assert.equal(evidence.wasmSHA256, expected, 'Wrong release in browser');
    }
    for (const name of files) {
      if (evidence.files.length) await page.reload();
      const result = {};
      evidence.files.push(result);
      await exercise(page, name, manifest, result);
      if (result.playbackError) evidence.errors.push(name + ' playback: ' + result.playbackError);
      save();
    }
    assert.deepEqual(evidence.errors, [], 'browser checks failed');
    log('Passed', mode);
  } catch (error) {
    evidence.failure = error.message;
    await screenshot(page, 'failure').catch(() => {});
    throw error;
  } finally {
    save();
    await context.close();
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; }).finally(() => server?.kill());

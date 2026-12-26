'use strict';

const assert = require('assert').strict;
const { createHash } = require('crypto');
const fs = require('fs');
const path = require('path');
process.env.PW_EXPERIMENTAL_SERVICE_WORKER_NETWORK_EVENTS = '1';
const { chromium } = require('playwright-core');

const [, , address, input, output] = process.argv;
if (!output) throw Error('usage: node scripts/compare-browser.js URL INPUT_MOV OUT_DIR');
const site = new URL(address);
const local = ['127.0.0.1', 'localhost'].includes(site.hostname);
assert(site.protocol === 'https:' || (local && site.protocol === 'http:'));
assert(site.pathname.endsWith('/') && !site.search && !site.hash && !site.username && !site.password);
const url = name => new URL(name, site).href;
const dist = path.resolve(process.env.MIDDLEOUT_DIST || path.join(__dirname, '../dist'));
const assets = fs.readdirSync(dist, { recursive: true }).filter(name =>
  !name.startsWith('.') && !name.endsWith('.d.ts') && fs.statSync(path.join(dist, name)).isFile());
const allowed = new Set([site.href, ...assets.map(url)]);
const dest = name => path.resolve(output, name);
const size = file => fs.statSync(file).size;
const log = (...args) => console.log(new Date().toISOString(), ...args);
const executablePath = process.env.CHROME_BIN || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const report = {
  url: site.href, started: new Date().toISOString(), executablePath, headless: true,
  offline: process.env.TEST_OFFLINE === '1', originalBytes: size(input),
  requests: [], network: [], workers: [], errors: [],
};

async function hash(file) {
  const digest = createHash('sha256');
  for await (const chunk of fs.createReadStream(file)) digest.update(chunk);
  return digest.digest('hex');
}

async function monitor(context, page) {
  const check = (source, method, href, body) => {
    if (href.startsWith('blob:') || href.startsWith('data:')) return;
    const ok = allowed.has(href) && ['GET', 'HEAD'].includes(method) && !body;
    report.requests.push({ source, method, url: ok ? href : '[unexpected]', body });
    if (!ok) report.errors.push('Unexpected request from ' + source);
  };
  const cdp = await context.newCDPSession(page);
  cdp.on('Network.requestWillBeSent', ({ request: r }) =>
    check('Chrome', r.method, r.url, !!(r.hasPostData || r.postData)));
  cdp.on('Network.webSocketCreated', () => report.errors.push('Unexpected WebSocket'));
  await cdp.send('Network.enable');
  context.on('request', r =>
    check(r.serviceWorker() ? 'service worker' : 'page or worker', r.method(), r.url(), !!r.postDataBuffer()));
  await context.route('**/*', route => {
    const r = route.request();
    if (allowed.has(r.url()) && ['GET', 'HEAD'].includes(r.method()) && !r.postDataBuffer()) {
      report.network.push(r.url());
      return route.continue();
    }
    report.errors.push('Blocked outgoing ' + r.method());
    return route.abort();
  });
  await context.routeWebSocket('**/*', socket => {
    report.errors.push('Blocked WebSocket');
    return socket.close();
  });
  page.on('worker', worker => report.workers.push(worker.url()));
  page.on('pageerror', error => report.errors.push(error.message));
}

async function visit(page) {
  const response = await page.goto(site.href);
  assert.equal(response.status(), 200);
  assert.equal(page.url(), site.href);
  await page.waitForFunction(() => navigator.serviceWorker.controller);
  report.controller = await page.evaluate(() => navigator.serviceWorker.controller.scriptURL);
  assert.equal(report.controller, url('sw.js'));
  report.assets = await page.evaluate(async names => {
    const hashes = {};
    for (const name of names) {
      const href = new URL(name, location.href).href;
      const asset = name === 'sw.js' ? await fetch(href, { cache: 'no-store' }) : await caches.match(href);
      if (!asset?.ok || asset.url !== href) throw Error('Missing asset ' + href);
      const digest = await crypto.subtle.digest('SHA-256', await asset.arrayBuffer());
      hashes[name] = Array.from(new Uint8Array(digest), n => n.toString(16).padStart(2, '0')).join('');
    }
    return hashes;
  }, assets);
  for (const name of assets) {
    assert.equal(report.assets[name], await hash(path.join(dist, name)), name + ' differs from local release');
  }
  assert(report.requests.some(r => r.source === 'service worker' && r.url === url('middleout.wasm')));
  if (report.offline) {
    await page.context().setOffline(true);
    const reload = await page.reload();
    assert(reload.fromServiceWorker() && await page.evaluate(() => !navigator.onLine));
  }
  report.title = await page.title();
  assert.match(report.title, /The Pied Piper Project/i);
  await page.locator('.brand').waitFor({ state: 'visible' });
  report.brand = await page.locator('.brand').evaluate(el => ({
    text: el.innerText, image: el.querySelector('img')?.currentSrc, alt: el.querySelector('img')?.alt,
    width: el.querySelector('img')?.naturalWidth, height: el.querySelector('img')?.naturalHeight,
  }));
  assert.equal(report.brand.image, url('logo.png'));
  assert(report.brand.width > 0 && report.brand.height > 0);
  report.favicon = await page.locator('link[rel="icon"]').first().evaluate(el => el.href);
  report.manifest = await page.locator('link[rel="manifest"]').evaluate(el => el.href);
  assert.equal(report.favicon, url('favicon.svg'));
  assert.equal(report.manifest, url('manifest.webmanifest'));
  await page.screenshot({ path: dest('site.png'), fullPage: true });
  log('Verified assets and branding', report.title, report.assets['middleout.wasm']);
}

async function drop(page) {
  const picker = await page.evaluateHandle(() => {
    const element = document.createElement('input');
    element.type = 'file';
    element.hidden = true;
    document.body.append(element);
    return element;
  });
  await picker.setInputFiles(path.resolve(input));
  const dataTransfer = await picker.evaluateHandle(element => {
    const transfer = new DataTransfer();
    transfer.items.add(element.files[0]);
    element.remove();
    return transfer;
  });
  await picker.dispose();
  for (const type of ['dragenter', 'dragover', 'drop']) {
    await page.locator('.drop').dispatchEvent(type, { dataTransfer });
  }
  await dataTransfer.dispose();
  assert.equal(await page.locator('#name').textContent(), path.basename(input));
}

async function encode(page) {
  const button = page.locator('#compare');
  await button.waitFor({ state: 'visible' });
  assert.match(await button.innerText(), /Compare OFF and ON/i);
  const progress = await page.evaluateHandle(() => {
    const bar = document.querySelector('#compareProgress');
    const status = document.querySelector('#compareStatus');
    const state = { visible: false, changes: 0, samples: [] };
    const observer = new MutationObserver(() => {
      if (!bar.getClientRects().length) return;
      state.visible = true;
      state.changes++;
      const entry = { value: bar.value, max: bar.max, status: status.textContent };
      if (state.samples.length < 10 || state.changes % 100 === 0) state.samples.push(entry);
    });
    for (const node of [bar, status]) {
      observer.observe(node, { attributes: true, childList: true, subtree: true, characterData: true });
    }
    return state;
  });
  const start = Date.now();
  await button.click();
  const timer = setInterval(async () => {
    log('Comparing', await page.locator('#compareStatus').innerText({ timeout: 3000 }).catch(() => 'working'));
  }, 15000);
  try {
    await page.waitForFunction(() => {
      const error = document.querySelector('#compareError')?.textContent.trim();
      if (error) throw Error(error);
      return ['offSave', 'onSave'].every(id => {
        const link = document.getElementById(id);
        return link?.href.startsWith('blob:') && link.getClientRects().length;
      });
    }, null, { polling: 300, timeout: 40 * 60 * 1000 });
  } finally {
    clearInterval(timer);
    report.elapsedMs = Date.now() - start;
    report.progress = await progress.jsonValue();
    await progress.dispose();
  }
  report.status = await page.locator('#compareStatus').innerText();
  report.savings = await page.locator('#comparisonSavings').innerText();
  report.vectors = await page.locator('#vectors').innerText();
  report.encoder = await page.evaluate(() => {
    const { stats, frames } = window.__middleoutCompare || {};
    return { stats, frames };
  });
  log('Encoded', report.status, report.savings, report.encoder);
}

async function preview(page, mode, result) {
  const player = page.locator('#' + mode + 'Preview');
  const link = await page.locator('#' + mode + 'Save').getAttribute('href');
  await player.waitFor({ state: 'visible' });
  await page.waitForFunction(id => {
    const m = document.getElementById(id);
    if (m.error) throw Error(m.error.message);
    return m.controls && m.readyState >= 1 && Number.isFinite(m.duration) && m.duration > 0;
  }, mode + 'Preview');
  const src = await player.evaluate(m => m.currentSrc);
  assert.equal(src, link, 'Preview and download must reference the same blob');
  result.sameBlob = true;
  await player.press('Space');
  await page.waitForFunction(id => {
    const m = document.getElementById(id);
    if (m.error) throw Error(m.error.message);
    return !m.paused && m.currentTime > Math.min(0.35, m.duration / 4);
  }, mode + 'Preview');
  await player.press('Space');
  await page.waitForFunction(id => document.getElementById(id).paused, mode + 'Preview');
  const media = await player.evaluate(m => ({
    width: m.videoWidth, height: m.videoHeight, duration: m.duration, paused: m.currentTime,
    decodedFrames: m.getVideoPlaybackQuality().totalVideoFrames,
  }));
  result.playback = media;
  assert(media.width > 0 && media.height > 0 && media.decodedFrames > 0 && media.paused < media.duration);
  await page.waitForTimeout(250);
  assert.equal(await player.evaluate(m => m.currentTime), media.paused);
  media.seeks = [];
  for (const target of [media.duration / 2, media.duration - Math.min(0.25, media.duration * 0.05)]) {
    await player.evaluate((m, time) => { m.currentTime = time; }, target);
    await page.waitForFunction(({ id, time }) => {
      const m = document.getElementById(id);
      if (m.error) throw Error(m.error.message);
      return m.paused && !m.seeking && m.readyState >= 2 && Math.abs(m.currentTime - time) < 0.1;
    }, { id: mode + 'Preview', time: target });
    media.seeks.push(await player.evaluate(m => m.currentTime));
  }
  log(mode, 'Play, Pause and Seek passed', media);
  result.blob = await player.evaluate(async m => {
    const response = await fetch(m.currentSrc);
    const data = await response.arrayBuffer();
    const digest = await crypto.subtle.digest('SHA-256', data);
    return {
      type: response.headers.get('content-type'), bytes: data.byteLength,
      sha256: Array.from(new Uint8Array(digest), n => n.toString(16).padStart(2, '0')).join(''),
    };
  });
}

async function download(page, mode) {
  const result = report[mode] = {
    display: await page.locator('#' + mode + 'Size').innerText(),
    change: await page.locator('#' + mode + 'Change').innerText(),
  };
  try {
    await preview(page, mode, result);
  } catch (error) {
    report.errors.push(mode + ' preview: ' + error.message);
    log(mode, 'Preview failed', error.message);
  }
  const [download] = await Promise.all([
    page.waitForEvent('download'), page.locator('#' + mode + 'Save').click(),
  ]);
  const file = dest(mode + '.mp4');
  result.suggestedFilename = download.suggestedFilename();
  await download.saveAs(file);
  await download.delete();
  result.bytes = size(file);
  result.sha256 = await hash(file);
  result.savedPercent = 100 * (report.originalBytes - result.bytes) / report.originalBytes;
  if (!result.display.replace(/[,\s]/g, '').includes(String(result.bytes))) report.errors.push(mode + ': incorrect displayed bytes');
  if (!result.suggestedFilename.toLowerCase().endsWith('.' + mode + '.mp4')) report.errors.push(mode + ': unexpected filename');
  if (result.blob?.type !== 'video/mp4' || result.blob?.sha256 !== result.sha256) report.errors.push(mode + ': preview bytes or type mismatch');
  log(mode, 'Saved', result.bytes, result.sha256);
}

async function main() {
  fs.mkdirSync(output, { recursive: true });
  for (const file of ['off.mp4', 'on.mp4', 'compare-browser.json']) assert(!fs.existsSync(dest(file)), 'Use a fresh output directory');
  report.inputSHA256 = await hash(input);
  const context = await chromium.launchPersistentContext('', {
    executablePath, headless: true, acceptDownloads: true, viewport: { width: 1500, height: 1000 },
    args: local && process.env.TEST_SPKI ? ['--ignore-certificate-errors-spki-list=' + process.env.TEST_SPKI] : [],
  });
  report.version = context.browser().version();
  const page = context.pages()[0];
  page.setDefaultTimeout(60000);
  try {
    report.initialCookies = (await context.cookies()).length;
    assert.equal(report.initialCookies, 0);
    await monitor(context, page);
    await visit(page);
    await drop(page);
    await encode(page);
    for (const mode of ['off', 'on']) await download(page, mode);
    report.savedBytes = report.off.bytes - report.on.bytes;
    report.relativePercent = 100 * report.savedBytes / report.off.bytes;
    report.percentagePoints = 100 * report.savedBytes / report.originalBytes;
    report.ceilingBytes = Math.floor(2 * report.originalBytes / 11);
    report.gapBytes = report.on.bytes - report.ceilingBytes;
    await page.screenshot({ path: dest('compare.png'), fullPage: true });
    assert(report.progress.visible && report.progress.changes, 'Expected visible progress');
    assert(report.encoder.frames > 0 && report.encoder.stats?.length === 2, 'Missing encoder stats');
    assert(report.workers.includes(url('compare.js')) && report.workers.every(href => allowed.has(href)), 'Missing or unexpected worker');
    assert.deepEqual(report.errors, []);
    report.passed = true;
  } catch (error) {
    report.failure = error.message;
    await page.screenshot({ path: dest('failure.png'), fullPage: true }).catch(() => {});
    throw error;
  } finally {
    await context.close();
    if (report.errors.length) report.passed = false;
    fs.writeFileSync(dest('compare-browser.json'), JSON.stringify(report, null, 2) + '\n');
  }
  assert.deepEqual(report.errors, []);
  log('Verified comparison', site.href, 'No uploads observed');
}

main().catch(error => { console.error(error); process.exitCode = 1; });

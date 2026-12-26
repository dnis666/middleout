'use strict';

const assert = require('assert').strict;
const { spawnSync } = require('child_process');
const { createHash } = require('crypto');
const fs = require('fs');
const path = require('path');
process.env.PW_EXPERIMENTAL_SERVICE_WORKER_NETWORK_EVENTS = '1';
const { chromium } = require('playwright-core');

const [, , address, fixtures, output] = process.argv;
if (!output) throw Error('usage: node scripts/production-check.js HTTPS_URL FIXTURES OUTPUT');
const site = new URL(address);
assert(site.protocol === 'https:' || (site.protocol === 'http:' && site.hostname === '127.0.0.1'));
assert(site.pathname.endsWith('/') && !site.search && !site.hash && !site.username && !site.password);
const url = name => new URL(name, site).href;
const assets = ['', 'index.html', 'app.js', 'style.css', 'middleout.js', 'worker.js', 'middleout.wasm', 'movie.js', 'compare.js', 'logo.png', 'favicon.svg', 'manifest.webmanifest', 'sw.js'];
const allowed = new Set(assets.map(url));
const media = href => href.startsWith(url('media/')) && /^[a-f0-9-]{36}$/.test(href.slice(url('media/').length));
const dest = name => path.resolve(output, name);
const hash = file => createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const executablePath = process.env.CHROME_BIN || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const report = {
  url: site.href, started: new Date().toISOString(), executablePath,
  localWasm: hash(path.join(process.env.MIDDLEOUT_DIST || path.join(__dirname, '../dist'), 'middleout.wasm')),
  sessions: [], files: [{ name: 'audio.wav' }, { name: 'drive.mp4' }],
};

async function monitor(context, page, data) {
  const cdp = await context.newCDPSession(page);
  const check = (source, method, href, body) => {
    if (href.startsWith('blob:') || href.startsWith('data:')) return;
    data.requests.push({ source, method, url: href, body });
    if (!['GET', 'HEAD'].includes(method) || body || !(allowed.has(href) || media(href))) {
      data.errors.push('Unexpected request ' + method + ' ' + href);
    }
  };
  cdp.on('Network.requestWillBeSent', ({ request: r }) =>
    check('Chrome', r.method, r.url, !!(r.hasPostData || r.postData)));
  cdp.on('Network.webSocketCreated', ({ url }) => data.errors.push('WebSocket ' + url));
  await cdp.send('Network.enable');
  context.on('request', r =>
    check(r.serviceWorker() ? 'service worker' : 'page or worker', r.method(), r.url(), !!r.postDataBuffer()));
  context.on('response', response => {
    if (!media(response.url())) return;
    const local = response.fromServiceWorker();
    data.media.push({ status: response.status(), local });
    if (!local) data.errors.push('Media request escaped the service worker');
  });
  await context.route('**/*', route => {
    const r = route.request();
    if (allowed.has(r.url()) && ['GET', 'HEAD'].includes(r.method()) && !r.postDataBuffer()) {
      data.network.push(r.url());
      return route.continue();
    }
    data.errors.push('Blocked outgoing request ' + r.method() + ' ' + r.url());
    return route.abort();
  });
  page.on('pageerror', e => data.errors.push(e.message));
  page.on('worker', worker => data.workers.push(worker.url()));
}

async function visit(page, data) {
  const response = await page.goto(site.href);
  assert.equal(response.status(), 200);
  assert.equal(page.url(), site.href);
  await page.waitForFunction(() => navigator.serviceWorker.controller);
  data.controller = await page.evaluate(() => navigator.serviceWorker.controller.scriptURL);
  assert.equal(data.controller, url('sw.js'));
  data.cached = await page.evaluate(async names => {
    const hashes = {};
    for (const name of names) {
      const href = new URL(name, location.href).href;
      const cached = await caches.match(href);
      if (!cached?.ok || cached.url !== href) throw Error('Missing cached asset ' + href);
      const digest = await crypto.subtle.digest('SHA-256', await cached.arrayBuffer());
      hashes[name] = Array.from(new Uint8Array(digest), n => n.toString(16).padStart(2, '0')).join('');
    }
    return hashes;
  }, assets.filter(name => name !== 'sw.js'));
  assert.equal(data.cached['middleout.wasm'], report.localWasm, 'deployed Wasm differs from dist');
  console.log('Fresh session', data.phase, data.version, data.controller, data.cached['middleout.wasm']);
}

async function drop(page, file) {
  const picker = await page.evaluateHandle(() => {
    const input = document.createElement('input');
    input.type = 'file';
    input.hidden = true;
    document.body.append(input);
    return input;
  });
  await picker.setInputFiles(file);
  const dataTransfer = await picker.evaluateHandle(input => {
    const transfer = new DataTransfer();
    transfer.items.add(input.files[0]);
    input.remove();
    return transfer;
  });
  await picker.dispose();
  for (const type of ['dragenter', 'dragover', 'drop']) {
    await page.locator('.drop').dispatchEvent(type, { dataTransfer });
  }
  await dataTransfer.dispose();
  assert.equal(await page.locator('#name').textContent(), path.basename(file));
}

async function save(page, action, name) {
  const filename = action === 'pack' ? name + '.mo' : name;
  const target = dest(filename);
  assert(!fs.existsSync(target), 'Choose a fresh output directory');
  await page.locator('#' + action).click();
  await page.waitForFunction(() => {
    const error = document.querySelector('#error').textContent;
    if (error) throw Error(error);
    return document.querySelector('#save[href]')?.offsetWidth > 0;
  });
  const [file] = await Promise.all([page.waitForEvent('download'), page.locator('#save').click()]);
  assert.equal(file.suggestedFilename(), filename);
  await file.saveAs(target);
  await file.delete();
  await page.screenshot({ path: dest(action + '-' + name + '.png'), fullPage: true });
  return fs.statSync(target).size;
}

async function playback(page) {
  const player = page.locator('#media');
  await page.waitForFunction(() => {
    const m = document.querySelector('#media');
    if (m.error) throw Error(m.error.message);
    return m.controls && m.readyState >= 1 && Number.isFinite(m.duration);
  });
  await player.press('Space');
  await page.waitForFunction(() => {
    const m = document.querySelector('#media');
    return !m.paused && m.currentTime > 0.3;
  });
  await player.press('Space');
  await page.waitForFunction(() => document.querySelector('#media').paused);
  const paused = await player.evaluate(m => m.currentTime);
  await page.waitForTimeout(300);
  assert.equal(await player.evaluate(m => m.currentTime), paused);
  let position = paused;
  for (let i = 0; i < 256 && position - paused < 2; i++) {
    await player.press('ArrowRight');
    await page.waitForFunction(time => {
      const m = document.querySelector('#media');
      return m.paused && !m.seeking && m.readyState >= 2 && m.currentTime > time;
    }, position);
    position = await player.evaluate(m => m.currentTime);
  }
  assert(position - paused >= 2);
  const info = await player.evaluate(m => ({ duration: m.duration, width: m.videoWidth, height: m.videoHeight }));
  return { ...info, paused, afterSeek: position };
}

async function session(phase) {
  const context = await chromium.launchPersistentContext('', {
    executablePath, headless: true, acceptDownloads: true, viewport: { width: 1500, height: 980 },
    args: site.hostname === '127.0.0.1' && process.env.TEST_SPKI ?
      ['--ignore-certificate-errors-spki-list=' + process.env.TEST_SPKI] : [],
  });
  const page = context.pages()[0];
  const data = { phase, version: context.browser().version(), requests: [], network: [], media: [], workers: [], errors: [] };
  report.sessions.push(data);
  try {
    assert.equal((await context.cookies()).length, 0);
    await monitor(context, page, data);
    await visit(page, data);
    for (const item of report.files) {
      const source = path.resolve(fixtures, item.name);
      if (phase === 'pack') {
        item.originalBytes = fs.statSync(source).size;
        await drop(page, source);
        item.archiveBytes = await save(page, phase, item.name);
        item.sizes = await page.locator('#original, #archive, #change').allTextContents();
        assert.equal(item.sizes[1], item.archiveBytes.toLocaleString('en-US') + ' bytes');
      } else {
        const previous = data.media.length;
        await drop(page, dest(item.name + '.mo'));
        item.playback = await playback(page);
        assert(data.media.length > previous, 'missing service worker media response');
        if (item.name.endsWith('.mp4')) assert(item.playback.width > 0 && item.playback.height > 0);
        item.restoredBytes = await save(page, phase, item.name);
        const cmp = spawnSync('cmp', [source, dest(item.name)]);
        item.cmp = cmp.status;
        assert.equal(cmp.status, 0);
        item.sha256 = hash(source);
        assert.equal(hash(dest(item.name)), item.sha256);
      }
      console.log(phase, JSON.stringify(item));
    }
    assert(data.workers.length >= 2 && data.workers.every(w => w === url('worker.js')));
    assert(data.requests.some(r => r.source === 'service worker' && r.url === url('middleout.wasm')));
    assert.deepEqual(data.errors, []);
  } finally {
    await context.close();
  }
  assert.deepEqual(data.errors, []);
}

async function main() {
  fs.mkdirSync(output, { recursive: true });
  try {
    await session('pack');
    await session('restore');
    report.passed = true;
    console.log('Verified', site.href, 'No uploads observed');
  } catch (error) {
    report.failure = error.message;
    throw error;
  } finally {
    fs.writeFileSync(dest('production-check.json'), JSON.stringify(report, null, 2) + '\n');
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; });

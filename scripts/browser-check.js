'use strict';

const assert = require('assert').strict;
const fs = require('fs');
const path = require('path');
const { chromium } = require('playwright-core');

async function hashCanvas(canvas, { width, height }) {
  if (canvas.width !== width || canvas.height !== height) throw Error('wrong canvas dimensions');
  const rgba = canvas.getContext('2d').getImageData(0, 0, width, height).data;
  const rgb = new Uint8Array(width * height * 3);
  for (let i = 0, j = 0; i < rgba.length; i += 4) {
    if (rgba[i + 3] !== 255) throw Error('unexpected transparent pixel');
    rgb[j++] = rgba[i];
    rgb[j++] = rgba[i + 1];
    rgb[j++] = rgba[i + 2];
  }
  const digest = await crypto.subtle.digest('SHA-256', rgb);
  return Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, '0')).join('');
}

async function verifyStereo(page, manifest, dir, evidence) {
  const { width, height, frames, fps } = manifest;
  const viewBytes = width * height * 3;
  const samples = [...manifest.samples].sort((a, b) => a.index - b.index);
  if (manifest.original !== undefined) assert.equal(frames * 2 * viewBytes, manifest.original);
  if (frames * 2 * viewBytes > 2 ** 32) {
    assert(samples.some(s => s.index * 2 * viewBytes > 2 ** 32), 'need a sample beyond 4 GiB');
  }
  assert.equal(samples[0].index, 0);
  assert(samples.some(s => Math.abs(s.index - frames / 2) <= Math.max(1, frames / 10)), 'need a middle frame');
  assert(samples.some(s => s.index >= Math.floor(frames * .9) && s.index < frames - 1), 'need a near-end frame');
  assert.equal(samples.at(-1).index, frames - 1);
  evidence.referenceSHA256 = manifest.sha256;
  evidence.info = { width, height, frames, fps };
  const player = page.locator('#player');
  const seek = page.locator('#seek');
  const current = async () => Number(await player.getAttribute('data-frame'));
  const waitFor = index => page.waitForFunction(i => {
    for (const error of document.querySelectorAll('#error, #playbackError, #status.error')) {
      if (error.offsetWidth && error.textContent.trim()) throw Error(error.textContent);
    }
    return document.querySelector('#player')?.dataset.frame === String(i);
  }, index);
  await waitFor(0);
  if (evidence.archiveBytes !== undefined) {
    evidence.firstFrameBytesRead = await page.evaluate(() => window.__middleoutBytesRead);
    console.log('Bytes read at first stereo pair', evidence.firstFrameBytesRead, 'of', evidence.archiveBytes);
    assert(evidence.firstFrameBytesRead > 0 && evidence.firstFrameBytesRead < evidence.archiveBytes,
      'first frame must be displayed after a partial archive read');
  }
  const [leftBox, rightBox] = await Promise.all(['#left', '#right'].map(id => page.locator(id).boundingBox()));
  assert(leftBox && rightBox && leftBox.x + leftBox.width <= rightBox.x + 1
    && Math.abs(leftBox.y - rightBox.y) < leftBox.height, 'expected visible side-by-side views');
  assert.equal(await seek.getAttribute('type'), 'range');
  assert.equal(Number(await seek.getAttribute('max')), frames - 1);
  evidence.samples = [];

  async function verify(sample) {
    const { index } = sample;
    await waitFor(index);
    const result = { index, leftOffset: index * 2 * viewBytes, rightOffset: (index * 2 + 1) * viewBytes };
    if (sample.offset !== undefined) assert.equal(result.leftOffset, sample.offset);
    for (const side of ['left', 'right']) {
      result[side] = await page.locator('#' + side).evaluate(hashCanvas, { width, height });
      assert.equal(result[side], sample[side], `frame ${index}, ${side} RGB24 SHA-256`);
    }
    assert.equal(await current(), index);
    result.screenshot = `frame-${index}.png`;
    await page.screenshot({ path: path.join(dir, result.screenshot), fullPage: true });
    evidence.samples.push(result);
    console.log('Both eyes matched', JSON.stringify(result));
  }

  await verify(samples[0]);
  await page.locator('#play').click();
  const advance = Math.max(1, Math.min(10, Math.floor(frames / 4)));
  await page.waitForFunction(min => Number(document.querySelector('#player').dataset.frame) >= min, advance);
  await page.locator('#pause').click();
  const paused = await current();
  assert(paused > 0 && paused < frames - 1, 'expected playback to advance before pause');
  const holdMs = Math.max(500, Math.ceil(3000 / fps));
  await page.waitForTimeout(holdMs);
  assert.equal(await current(), paused, 'frames advanced after Pause');
  evidence.playback = { start: 0, paused, holdMs };
  for (const side of ['left', 'right']) {
    const digest = await page.locator('#' + side).evaluate(hashCanvas, { width, height });
    assert.notEqual(digest, samples[0][side], `${side} view stayed on frame 0`);
    evidence.playback[side] = digest;
  }
  console.log('Play and Pause passed', JSON.stringify(evidence.playback));
  for (const sample of samples.slice(1)) {
    if (sample.index === frames - 1) await seek.press('End');
    else await seek.fill(String(sample.index));
    await verify(sample);
  }
}

async function main() {
  if (process.argv.length !== 5) throw Error('usage: node scripts/browser-check.js URL HASHES.json OUTPUT_DIR');
  const [, , address, hashes, dir] = process.argv;
  const url = new URL(address);
  assert(url.protocol === 'http:' && url.hostname === '127.0.0.1', 'expected loopback player URL');
  const manifest = JSON.parse(fs.readFileSync(hashes, 'utf8'));
  fs.mkdirSync(dir, { recursive: true });
  const executablePath = process.env.CHROME_BIN || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
  const browser = await chromium.launch({ executablePath, headless: true });
  try {
    const evidence = { executablePath, version: browser.version(), headless: true, url: url.href };
    console.log('Browser', JSON.stringify(evidence));
    const page = await browser.newPage({ viewport: { width: 1600, height: 900 }, serviceWorkers: 'block' });
    page.setDefaultTimeout(90000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/*', route => new URL(route.request().url()).origin === url.origin
      ? route.continue() : route.abort());
    await page.goto(url.href, { waitUntil: 'domcontentloaded' });
    const info = await page.evaluate(async () => (await fetch('/info')).json());
    for (const key of ['width', 'height', 'frames', 'fps']) assert.equal(info[key], manifest[key], key);
    await verifyStereo(page, manifest, dir, evidence);
    assert.deepEqual(errors, [], 'uncaught errors in player');
    fs.writeFileSync(path.join(dir, 'browser-check.json'), JSON.stringify(evidence, null, 2) + '\n');
  } finally { await browser.close(); }
}

module.exports = { verifyStereo };
if (require.main === module) main().catch(error => { console.error(error); process.exitCode = 1; });

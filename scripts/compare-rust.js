'use strict';

const assert = require('assert').strict;
const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFileSync } = require('child_process');
const { gzipSync, gunzipSync } = require('zlib');
const { compress, decompress } = require('../middleout');

const root = path.join(__dirname, '..');
const target = process.env.CARGO_TARGET_DIR || path.join(root, 'target');
const rust = path.join(target, 'release', process.platform === 'win32' ? 'middleout.exe' : 'middleout');
const size = file => fs.statSync(file).size;
const gzip = data => gzipSync(data, { level: 6 });

function chunk(id, data) {
  const bytes = Buffer.alloc(8 + data.length + (data.length & 1), 0xa5);
  bytes.write(id);
  bytes.writeUInt32LE(data.length, 4);
  data.copy(bytes, 8);
  return bytes;
}

function wav(channels, bits, pcm, metadata = []) {
  const width = channels * bits / 8;
  const fmt = Buffer.alloc(16);
  fmt.writeUInt16LE(1, 0);
  fmt.writeUInt16LE(channels, 2);
  fmt.writeUInt32LE(48000, 4);
  fmt.writeUInt32LE(48000 * width, 8);
  fmt.writeUInt16LE(width, 12);
  fmt.writeUInt16LE(bits, 14);
  return chunk('RIFF', Buffer.concat([
    Buffer.from('WAVE'), chunk('fmt ', fmt), ...metadata, chunk('data', pcm),
  ]));
}

function fixtures() {
  let seed = 42;
  function next() {
    seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5;
    return seed >>> 0;
  }
  function stereo(width, seconds, amplitude) {
    const samples = [0, 0];
    const pcm = Buffer.alloc(seconds * 48000 * 2 * width);
    for (let i = 0; i < pcm.length / width; i++) {
      const delta = (next() % (2 * amplitude)) - amplitude;
      samples[i % 2] = Math.trunc(samples[i % 2] * 511 / 512) + delta;
      pcm.writeIntLE(samples[i % 2], i * width, width);
    }
    return pcm;
  }
  const records = Array.from({ length: 24000 }, (_, i) => ({
    id: i, kind: i % 17, active: !!(i % 3), name: `record-${i % 391}`,
  }));
  const random = Buffer.from(Array.from({ length: 65536 }, () => next() & 255));
  return {
    'catalog.json': Buffer.from(JSON.stringify(records)),
    'rehearsal.wav': wav(2, 16, stereo(2, 4, 64)),
    'metadata24.wav': wav(2, 24, stereo(3, 2, 1024), [chunk('JUNK', Buffer.from('take 01'))]),
    'noise.wav': wav(1, 16, random),
    empty: Buffer.alloc(0),
    random,
    'random.gz': gzip(random),
  };
}

function audio(wave) {
  const chunks = {};
  for (let pos = 12; pos < wave.length;) {
    const len = wave.readUInt32LE(pos + 4);
    chunks[wave.toString('ascii', pos, pos + 4)] = wave.subarray(pos + 8, pos + 8 + len);
    pos += 8 + len + (len & 1);
  }
  return { format: chunks['fmt '].subarray(2, 16), samples: chunks.data };
}

function compare(dir, name, original, flac) {
  const input = path.join(dir, name);
  const js = input + '.v1.mo';
  const gz = input + '.gz6';
  fs.writeFileSync(input, original);
  fs.writeFileSync(js, compress(original));
  fs.writeFileSync(gz, gzip(original));
  assert(original.equals(decompress(fs.readFileSync(js))), `${name}: JS mismatch`);
  assert(original.equals(gunzipSync(fs.readFileSync(gz))), `${name}: gzip mismatch`);

  function check(archive) {
    const output = archive + '.restored';
    execFileSync(rust, ['unpack', archive, '-o', output]);
    assert(original.equals(fs.readFileSync(output)), `${archive}: Rust mismatch`);
    return size(archive);
  }
  function pack(...flags) {
    const archive = input + (flags.length ? '.generic.mo' : '.mo');
    execFileSync(rust, ['pack', input, '-o', archive, ...flags]);
    return check(archive);
  }
  const row = [name, size(input), check(js), pack('--generic'), pack(), size(gz)];
  if (flac && name.endsWith('.wav')) {
    const encoded = input + '.flac';
    const output = encoded + '.wav';
    execFileSync('flac', ['-s', '-8', '--no-padding', '-o', encoded, input], { stdio: 'pipe' });
    execFileSync('flac', ['-s', '-d', '-o', output, encoded]);
    const decoded = fs.readFileSync(output);
    assert.deepEqual(audio(decoded), audio(original), `${name}: FLAC PCM mismatch`);
    row.push(size(encoded), original.equals(decoded) ? 'yes' : 'no');
  } else row.push('—', '—');
  console.log(`| ${row.join(' | ')} |`);
}

function main(args) {
  if (args.length === 2 && args[0] === '--fixtures') {
    fs.mkdirSync(args[1], { recursive: true });
    for (const [name, bytes] of Object.entries(fixtures())) {
      fs.writeFileSync(path.join(args[1], name), bytes, { flag: 'wx' });
    }
    return;
  }
  if (args.length) throw new Error('usage: node scripts/compare-rust.js [--fixtures DIR]');
  let flac;
  try { flac = execFileSync('flac', ['--version'], { encoding: 'utf8' }).trim(); }
  catch (error) { if (error.code !== 'ENOENT') throw error; }
  console.log(`Node ${process.version}, zlib ${process.versions.zlib}, ${flac || 'FLAC unavailable'}`);
  console.log('| Fixture | Input | JS v1 | Rust generic | Rust auto | gzip 6 | FLAC 8 | FLAC WAV byte-exact? |');
  console.log('|---|---:|---:|---:|---:|---:|---:|:---:|');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'middleout-compare-'));
  try {
    for (const [name, bytes] of Object.entries(fixtures())) compare(dir, name, bytes, flac);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
}

main(process.argv.slice(2));

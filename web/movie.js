const videoFormat = 'Choose progressive 8-bit H.264 at 30 fps with square pixels and limited-range BT.709 color.';
const tracks = 'Choose a non-fragmented MOV or MP4 with one H.264 track and optional AAC audio.';
function check(ok, message = 'Invalid or incomplete MOV/MP4 data.') {
  if (!ok) throw Error(message);
}

const view = bytes => new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
const u16 = (bytes, i) => view(bytes).getUint16(i);
const u32 = (bytes, i) => view(bytes).getUint32(i);
const tag = (bytes, i) => String.fromCharCode(...bytes.subarray(i, i + 4));
function u64(bytes, i) {
  const n = Number(view(bytes).getBigUint64(i));
  check(Number.isSafeInteger(n));
  return n;
}

function boxHeader(bytes, remaining) {
  check(bytes.length >= 8 && (u32(bytes, 0) !== 1 || bytes.length >= 16), tracks);
  const first = u32(bytes, 0);
  const size = first === 1 ? u64(bytes, 8) : first || remaining;
  const header = first === 1 ? 16 : 8;
  check(size >= header && size <= remaining);
  return {size, header, type:tag(bytes, 4)};
}

function boxes(bytes, start = 0) {
  const list = [];
  for (let i = start; i < bytes.length;) {
    check(list.length < 1024);
    const {size, header, type} = boxHeader(bytes.subarray(i), bytes.length - i);
    list.push({type, data:bytes.subarray(i + header, i + size)});
    i += size;
  }
  return list;
}

function get(list, type, optional = false) {
  const matches = list.filter(box => box.type === type);
  check(matches.length === 1 || optional && !matches.length);
  return matches[0]?.data;
}

async function read(file, offset, size) {
  const bytes = new Uint8Array(await file.slice(offset, offset + size).arrayBuffer());
  check(bytes.length === size);
  return bytes;
}

function count(table, stride) {
  const n = u32(table, 4);
  check(table.length === 8 + n * stride);
  return n;
}

function sampleTable(list, video) {
  const sizes = get(list, 'stsz');
  const fixed = u32(sizes, 4);
  const total = u32(sizes, 8);
  check(total > 0 && total <= (video ? 216000 : 512000), 'Empty track or too many samples for comparison.');
  check(sizes.length === 12 + (fixed ? 0 : total * 4));
  const stsc = get(list, 'stsc');
  const runs = count(stsc, 12);
  const small = get(list, 'stco', true);
  const large = get(list, 'co64', true);
  check(!!small !== !!large);
  const n = count(small || large, small ? 4 : 8);
  check(runs && runs <= n && n <= total && u32(stsc, 8) === 1);
  const chunks = [], samples = [];
  let index = 0, run = 0;
  for (let i = 0; i < n; i++) {
    if (run + 1 < runs && u32(stsc, 8 + (run + 1) * 12) === i + 1) run++;
    const length = u32(stsc, 12 + run * 12);
    check(length && index + length <= total && u32(stsc, 16 + run * 12) === 1);
    const offset = small ? u32(small, 8 + 4 * i) : u64(large, 8 + 8 * i);
    let size = 0;
    for (let j = 0; j < length; j++, index++) {
      const bytes = fixed || u32(sizes, 12 + index * 4);
      check(bytes > 0 && bytes <= (video ? 8 * 1024 * 1024 : 65536));
      if (video) samples.push({offset:offset + size, size:bytes});
      size += bytes;
    }
    chunks.push({offset, size, first:index - length});
  }
  check(run + 1 === runs && index === total);
  return {chunks, samples, total};
}

function parseTrack(data) {
  const track = boxes(data);
  const tkhd = get(track, 'tkhd');
  const media = boxes(get(track, 'mdia'));
  const mdhd = get(media, 'mdhd');
  const handler = tag(get(media, 'hdlr'), 8);
  const video = handler === 'vide';
  check(video || handler === 'soun', tracks);
  check(tkhd[0] <= 1 && tkhd.length === (tkhd[0] ? 96 : 84));
  check(mdhd[0] <= 1 && mdhd.length === (mdhd[0] ? 36 : 24));
  const scale = u32(mdhd, mdhd[0] ? 20 : 12);
  const id = u32(tkhd, tkhd[0] ? 20 : 12);
  check(scale && id);
  const minf = boxes(get(media, 'minf'));
  const refs = get(boxes(get(minf, 'dinf')), 'dref');
  check(u32(refs, 4) === 1 && u32(get(boxes(refs, 8), 'url '), 0) === 1, tracks);
  const list = boxes(get(minf, 'stbl'));
  const stsd = get(list, 'stsd');
  const entries = boxes(stsd, 8);
  check(u32(stsd, 4) === 1 && entries.length === 1 && entries[0].type === (video ? 'avc1' : 'mp4a'), tracks);
  const entry = entries[0].data;
  check(u16(entry, 6) === 1);
  const edts = get(track, 'edts', true);
  const elst = edts && get(boxes(edts), 'elst');
  let start = 0;
  if (elst) {
    check(elst[0] <= 1 && count(elst, elst[0] ? 20 : 12) === 1 && u32(elst, elst.length - 4) === 65536,
      'Only single, normal-speed edits are supported.');
    start = elst[0] ? u64(elst, 16) : u32(elst, 12);
    check(start <= 0x7fffffff, 'Tracks with leading gaps are unsupported.');
  }
  const table = sampleTable(list, video);
  const stts = get(list, 'stts');
  const runs = count(stts, 8);
  let seen = 0, duration = 0;
  for (let i = 0; i < runs; i++) {
    const n = u32(stts, 8 + 8 * i);
    const delta = u32(stts, 12 + 8 * i);
    check(n && delta && (!video || delta * 30 === scale), videoFormat);
    seen += n;
    duration += n * delta;
  }
  check(seen === table.total && duration === (mdhd[0] ? u64(mdhd, 24) : u32(mdhd, 16)));
  check(video || !get(list, 'ctts', true), tracks);
  return {id, video, tkhd, mdhd, scale, list, entry, elst, start, ...table};
}

function presentation(track) {
  const {samples, list, start, scale} = track;
  const sync = get(list, 'stss', true);
  if (sync) {
    const n = count(sync, 4);
    for (let i = 0; i < n; i++) {
      const key = u32(sync, 8 + 4 * i);
      check(key && key <= samples.length);
      samples[key - 1].key = true;
    }
    check(samples[0].key);
  }
  const ctts = get(list, 'ctts', true);
  const runs = ctts ? count(ctts, 8) : 1;
  check(!ctts || ctts[0] <= 1);
  const seen = new Uint8Array(samples.length);
  let index = 0, delay = start;
  for (let r = 0; r < runs; r++) {
    const n = ctts ? u32(ctts, 8 + r * 8) : samples.length;
    const offset = !ctts ? 0 : ctts[0] ? view(ctts).getInt32(12 + r * 8) : u32(ctts, 12 + r * 8);
    check(n && index + n <= samples.length);
    delay = Math.max(delay, start - offset);
    for (let i = 0; i < n; i++, index++) {
      const pts = index + (offset - start) / (scale / 30);
      check(Number.isInteger(pts) && pts >= 0 && pts < samples.length && !seen[pts], videoFormat);
      seen[pts] = 1;
      samples[index].pts = pts;
      samples[index].key = !sync || !!samples[index].key;
    }
  }
  check(index === samples.length && delay <= 0x7fffffff);
  return delay;
}

function identity(bytes, start) {
  const matrix = [65536,0,0, 0,65536,0, 0,0,1 << 30];
  check(matrix.every((v,i) => v === u32(bytes, start + i * 4)), 'Rotated or scaled movies are unsupported.');
}

function validateSequence(description, width, height, tagged) {
  check(description[0] === 1 && description.length <= 65536 && (description[5] & 31) === 1, videoFormat);
  const end = 8 + u16(description, 6);
  check(end + 4 <= description.length && (description[8] & 31) === 7 && description[end] > 0);
  const nal = description.subarray(9, end);
  const rbsp = nal.filter((v,i) => v !== 3 || nal[i - 1] !== 0 || nal[i - 2] !== 0);
  let pos = 0;
  function bits(n = 1) {
    check(pos + n <= rbsp.length * 8);
    let value = 0;
    for (; n; n--, pos++) value = value * 2 + ((rbsp[pos >> 3] >> (7 - (pos & 7))) & 1);
    return value;
  }
  function golomb() {
    let n = 0;
    while (!bits()) check(++n <= 31);
    return 2 ** n - 1 + bits(n);
  }
  const profile = bits(8);
  check([66,77,88,100].includes(profile) && profile === description[1], videoFormat);
  bits(16);
  golomb();
  if (profile === 100) {
    check(golomb() === 1 && golomb() === 0 && golomb() === 0, videoFormat);
    bits();
    check(!bits(), videoFormat);
  }
  golomb();
  const order = golomb();
  if (order === 0) golomb();
  else if (order === 1) {
    bits();
    golomb();
    golomb();
    const refs = golomb();
    check(refs <= 255);
    for (let i = 0; i < refs; i++) golomb();
  } else check(order === 2);
  golomb();
  bits();
  check((golomb() + 1) * 16 === width && (golomb() + 1) * 16 === height && bits(), videoFormat);
  bits();
  check(!bits(), videoFormat);
  if (bits()) {
    if (bits()) {
      const ratio = bits(8);
      check(ratio === 1 || ratio === 255 && bits(16) === bits(16), videoFormat);
    }
    if (bits()) bits();
    if (bits()) {
      bits(3);
      check(!bits(), videoFormat);
      if (bits()) {
        check(bits(24) === 0x010101, videoFormat);
        tagged = true;
      }
    }
    if (bits()) check(!golomb() && !golomb(), videoFormat);
  }
  check(tagged, videoFormat);
}

function videoInfo(track) {
  const {entry, tkhd, samples} = track;
  const width = u16(entry, 24), height = u16(entry, 26);
  check(width && height && width <= 1280 && height <= 720 && !(width % 16 || height % 16),
    'Choose dimensions divisible by 16 up to 1280 × 720.');
  identity(tkhd, tkhd.length - 44);
  check(u32(tkhd, tkhd.length - 8) === width * 65536 && u32(tkhd, tkhd.length - 4) === height * 65536, videoFormat);
  const extras = boxes(entry, 78);
  const description = get(extras, 'avcC');
  const pasp = get(extras, 'pasp', true);
  const colr = get(extras, 'colr', true);
  const fiel = get(extras, 'fiel', true);
  check(!pasp || u32(pasp, 0) === u32(pasp, 4), videoFormat);
  check(!fiel || fiel[0] === 1, videoFormat);
  check(!get(extras, 'clap', true), videoFormat);
  if (colr) check((tag(colr, 0) === 'nclc' || tag(colr, 0) === 'nclx' && colr[10] === 0) &&
    [4,6,8].every(i => u16(colr, i) === 1), videoFormat);
  validateSequence(description, width, height, !!colr);
  return {width, height, frames:samples.length, description, samples, delay:presentation(track)};
}

function aacDescription(entry) {
  const version = u16(entry, 8);
  check(version <= 1, tracks);
  const extras = boxes(entry, version ? 44 : 28);
  const wave = get(extras, 'wave', true);
  const esds = get(wave ? boxes(wave) : extras, 'esds');
  let i = 4;
  function descriptor(type) {
    check(esds[i++] === type, tracks);
    for (let j = 0; j < 4; j++) if (!(esds[i++] & 128)) return;
    throw Error(tracks);
  }
  descriptor(3);
  i += 2;
  check(esds[i++] === 0, tracks);
  descriptor(4);
  check(esds[i] === 0x40 && (esds[i + 1] >> 2) === 5, tracks);
  const fields = entry.slice(0, 28);
  fields.fill(0, 8, 16);
  fields.fill(0, 20, 24);
  return box('mp4a', fields, box('esds', esds));
}

export async function openMovie(file) {
  check(Number.isSafeInteger(file.size));
  let metadata;
  const ranges = [];
  for (let i = 0, n = 0; i < file.size; n++) {
    check(n < 1024, tracks);
    const remaining = file.size - i;
    const {type, size, header} = boxHeader(await read(file, i, Math.min(16, remaining)), remaining);
    if (type === 'moov') {
      check(!metadata && size <= 16 * 1024 * 1024, 'Duplicate or oversized MOV/MP4 index.');
      metadata = boxes(await read(file, i + header, size - header));
    }
    if (type === 'mdat') ranges.push({start:i + header, end:i + size});
    check(type !== 'moof', tracks);
    i += size;
  }
  check(metadata && !get(metadata, 'mvex', true), tracks);
  const mvhd = get(metadata, 'mvhd');
  check(mvhd[0] <= 1 && mvhd.length === (mvhd[0] ? 112 : 100));
  identity(mvhd, mvhd.length - 64);
  const scale = u32(mvhd, mvhd[0] ? 20 : 12);
  check(scale > 0);
  const entries = metadata.filter(box => box.type === 'trak');
  check(entries.length === 1 || entries.length === 2, tracks);
  const parsed = entries.map(box => parseTrack(box.data));
  const video = parsed.find(t => t.video), audio = parsed.find(t => !t.video);
  check(video && (audio ? video.id !== audio.id : parsed.length === 1), tracks);
  let index = 0, end = 0;
  for (const chunk of parsed.flatMap(t => t.chunks).sort((a,b) => a.offset - b.offset)) {
    while (ranges[index] && ranges[index].end <= chunk.offset) index++;
    check(ranges[index] && chunk.offset >= Math.max(ranges[index].start, end));
    end = chunk.offset + chunk.size;
    check(end <= ranges[index].end);
  }
  if (audio) audio.description = aacDescription(audio.entry);
  const info = videoInfo(video);
  const duration = video.tkhd[0] ? u64(video.tkhd, 28) : u32(video.tkhd, 20);
  const edited = video.elst;
  if (edited) check((edited[0] ? u64(edited, 8) : u32(edited, 8)) === duration, videoFormat);
  check(Math.abs(duration - info.frames * scale / 30) < 1, videoFormat);
  return {file, mvhd, video, audio, ...info};
}

function join(...parts) {
  const bytes = new Uint8Array(parts.reduce((n, part) => n + part.length, 0));
  let i = 0;
  for (const part of parts) {
    bytes.set(part, i);
    i += part.length;
  }
  return bytes;
}
const ascii = s => new TextEncoder().encode(s);
function integers(values, width = 4) {
  const data = new Uint8Array(values.length * width);
  const out = view(data);
  for (let i = 0; i < values.length; i++) {
    if (width === 8) out.setBigUint64(i * width, BigInt(values[i]));
    else if (width === 4) out.setUint32(i * width, values[i]);
    else out.setUint16(i * width, values[i]);
  }
  return data;
}

const words = (...values) => integers(values);
function box(type, ...parts) {
  const length = parts.reduce((n, part) => n + part.length, 8);
  return join(words(length), ascii(type), ...parts);
}

function offsetsTable(offsets) {
  const wide = offsets.at(-1) > 0xffffffff;
  return box(wide ? 'co64' : 'stco', words(0, offsets.length), integers(offsets, wide ? 8 : 4));
}

function makeTrack(track, elst, entry, ...tables) {
  const name = track.video ? 'vide' : 'soun';
  const hdlr = box('hdlr', words(0, 0), ascii(name), words(0, 0, 0), Uint8Array.of(0));
  const header = track.video ? box('vmhd', words(1, 0, 0)) : box('smhd', words(0, 0));
  const dinf = box('dinf', box('dref', words(0, 1), box('url ', words(1))));
  const stbl = box('stbl', box('stsd', words(0, 1), entry), ...tables);
  const mdia = box('mdia', box('mdhd', track.mdhd), hdlr, box('minf', header, dinf, stbl));
  return box('trak', box('tkhd', track.tkhd), elst ? box('edts', box('elst', elst)) : [], mdia);
}

function videoTrack(movie, config, sizes, offsets, keys) {
  const {video, frames, delay, width, height} = movie;
  const fields = new Uint8Array(78);
  fields.set(integers([1], 2), 6);
  fields.set(integers([width, height], 2), 24);
  fields.set(words(72 << 16, 72 << 16, 0), 28);
  fields.set([0, 1, 9, ...ascii('MiddleOut')], 40);
  fields.set([0, 24, 255, 255], 74);
  const colr = box('colr', ascii('nclx'), integers([1, 1, 1], 2), Uint8Array.of(0));
  const entry = box('avc1', fields, config, colr, box('pasp', words(1, 1)));
  const duration = video.tkhd[0] ? video.tkhd.subarray(28, 36) : video.tkhd.subarray(20, 24);
  const elst = join(words(video.tkhd[0] << 24, 1), duration, integers([delay], duration.length), words(65536));
  return makeTrack(video, elst, entry,
    box('stts', words(0, 1, frames, video.scale / 30)),
    box('stss', words(0, keys.length), integers(keys)),
    delay ? box('ctts', words(0, 1, frames, delay)) : [],
    box('stsc', words(0, 1, 1, 1, 1)),
    box('stsz', words(0, 0, frames), integers(sizes)),
    offsetsTable(offsets));
}

function audioTrack(audio, offsets) {
  const tables = audio.list.filter(({type}) => ['stts','stsc','stsz','sgpd','sbgp'].includes(type));
  return makeTrack(audio, audio.elst, audio.description,
    ...tables.map(({type, data}) => box(type, data)), offsetsTable(offsets));
}

export function createMuxer(movie, handle) {
  const {audio, frames} = movie;
  const sizes = [], offsets = [], keys = [], audioOffsets = [];
  const ftyp = box('ftyp', ascii('isom'), words(512), ascii('isomiso2avc1mp41'));
  let position = ftyp.length + 16, config;

  function write(bytes, at) {
    if (handle.write(bytes, {at}) !== bytes.length) throw Error('Incomplete MP4 write. Check available storage.');
  }

  function add(bytes) {
    check(sizes.length < frames);
    let i = 0;
    if (!config) {
      const parameter = type => {
        check(u32(bytes, i) === 1 && (bytes[i + 4] & 31) === type);
        const start = i + 4;
        for (i = start; u32(bytes, i) !== 1; i++) check(i - start < 65535);
        return bytes.subarray(start, i);
      };
      const sps = parameter(7), pps = parameter(8);
      config = box('avcC', Uint8Array.of(1, sps[1], sps[2], sps[3], 255, 225),
        integers([sps.length], 2), sps, Uint8Array.of(1), integers([pps.length], 2), pps);
    }
    const nal = bytes[i + 4] & 31;
    check(u32(bytes, i) === 1 && (nal === 5 || nal === 1 && sizes.length > 0));
    if (nal === 5) keys.push(sizes.length + 1);
    const sample = bytes.slice(i);
    view(sample).setUint32(0, sample.length - 4);
    write(sample, position);
    sizes.push(sample.length);
    offsets.push(position);
    position += sample.length;
    while (audio && audioOffsets.length < audio.chunks.length) {
      const chunk = audio.chunks[audioOffsets.length];
      if (chunk.first * frames >= sizes.length * audio.total) break;
      audioOffsets.push(position);
      position += chunk.size;
    }
  }

  async function finish() {
    check(sizes.length === frames);
    if (audio) {
      for (const [i, chunk] of audio.chunks.entries()) {
        for (let j = 0; j < chunk.size; j += 262144) {
          const bytes = await read(movie.file, chunk.offset + j, Math.min(262144, chunk.size - j));
          write(bytes, audioOffsets[i] + j);
        }
      }
    }
    const moov = box('moov', box('mvhd', movie.mvhd), videoTrack(movie, config, sizes, offsets, keys),
      audio ? audioTrack(audio, audioOffsets) : []);
    write(moov, position);
    write(join(ftyp, words(1), ascii('mdat'), integers([position - ftyp.length], 8)), 0);
    handle.truncate(position + moov.length);
  }

  return {add, finish};
}

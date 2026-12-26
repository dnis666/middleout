const reader = new FileReaderSync();
let wasm, input, key, active, disk, reply, error, bytesRead, lastProgress;
let header, headerStart, byteArchive, ioError, port, available;
const insufficient = 'Insufficient browser storage. Free space or choose a direct destination.';
function memory(ptr, len) {
  return new Uint8Array(wasm.memory.buffer, ptr, len);
}
const io = {
  read_at(offset, ptr, count) {
    const start = Number(offset);
    try {
      if (byteArchive && count <= 8 && header && start >= headerStart &&
          start + count <= headerStart + header.length) {
        memory(ptr, count).set(header.subarray(start - headerStart, start - headerStart + count));
        return count;
      }
      const length = byteArchive && count <= 8 ? 24 : count;
      const chunk = new Uint8Array(reader.readAsArrayBuffer(input.slice(start, start + length)));
      bytesRead += chunk.length;
      if (chunk.length < count) return -1;
      if (start === 0 && count === 5) byteArchive = chunk[4] === 1 || chunk[4] === 2;
      if (length > count) {
        header = chunk;
        headerStart = start;
      }
      memory(ptr, count).set(chunk.subarray(0, count));
    } catch (e) {
      ioError = e;
      return -1;
    }
    if ((disk || port) && performance.now() - lastProgress > 200) {
      lastProgress = performance.now();
      postMessage({id: active, progress: {done: start + count, total: input.size}});
    }
    return count;
  },
  write_at(offset, ptr, count) {
    try {
      const position = Number(offset);
      if (port) {
        const data = memory(ptr, count).slice();
        const ack = new Promise(resolve => {
          port.onmessage = event => {
            if (event.data) ioError = Error(event.data);
            resolve(event.data ? -1 : count);
          };
        });
        port.postMessage({type:'write', position, data}, [data.buffer]);
        return ack;
      }
      if (position + count > available) throw Error(insufficient);
      return disk.write(memory(ptr, count), {at: position});
    } catch (e) {
      ioError = e;
      return -1;
    }
  },
  output(ptr, len) { reply = memory(ptr, len).slice(); },
  failure(ptr, len) { error = new TextDecoder().decode(memory(ptr, len)); }
};
const canSuspend = typeof WebAssembly.Suspending === 'function' && typeof WebAssembly.promising === 'function';
if (canSuspend) io.write_at = new WebAssembly.Suspending(io.write_at);
const ready = fetch(new URL('./middleout.wasm', import.meta.url))
  .then(res => res.arrayBuffer()).then(bytes => WebAssembly.instantiate(bytes, {io}))
  .then(({instance}) => { wasm = instance.exports; });

function call(fn, ...args) {
  reply = error = ioError = null;
  if (!wasm[fn](...args)) throw ioError || Error(error || 'Codec failed');
  return reply;
}

function describe() {
  const raw = call('inspect', BigInt(input.size));
  const view = new DataView(raw.buffer);
  const get = i => view.getUint32(i, true);
  const original = Number(view.getBigUint64(16, true));
  if (!Number.isSafeInteger(original)) throw Error('Unsupported file size');
  const info = {original, archive: input.size, kind: 'file', mime: 'application/octet-stream'};
  if (get(0)) return {...info, kind:'stereo', width:get(0), height:get(4), fps:get(8), frames:get(12)};
  const s = String.fromCharCode(...raw.subarray(24));
  if (s.startsWith('RIFF') && s.slice(8,12) === 'WAVE') info.mime = 'audio/wav';
  else if (s.startsWith('ID3') || (raw[24] === 255 && (raw[25] & 224) === 224)) info.mime = 'audio/mpeg';
  else if (s.slice(4,8) === 'ftyp') info.mime = 'video/mp4';
  else if (s.startsWith('\x1a\x45\xdf\xa3')) info.mime = 'video/webm';
  else if (s.startsWith('OggS')) info.mime = 'audio/ogg';
  else if (s.startsWith('fLaC')) info.mime = 'audio/flac';
  if (info.mime.startsWith('audio')) info.kind = 'audio';
  if (info.mime.startsWith('video')) info.kind = 'video';
  return info;
}

async function cleanup() {
  if (!navigator.locks || !navigator.storage?.getDirectory) return;
  const root = await navigator.storage.getDirectory();
  for await (const name of root.keys()) {
    if (/^middleout-output-[0-9a-f-]{36}$/.test(name)) {
      await navigator.locks.request(name, {ifAvailable:true}, async lock => {
        if (lock) await root.removeEntry(name, {recursive:true}).catch(() => {});
      });
    }
  }
}
const cleaned = cleanup().catch(() => {});

async function encodeOrRestore(task) {
  lastProgress = -Infinity;
  const v = task.video;
  const flags = (v?.temporal !== false ? 1 : 0) | (v?.cross !== false ? 2 : 0) | (v?.fullSearch ? 0 : 4);
  error = ioError = null;
  const convert = canSuspend ? WebAssembly.promising(wasm.convert) : wasm.convert;
  const ok = await convert(BigInt(input.size), task.op === 'restore' ? 1 : v ? 2 : 0,
    v?.width || 0, v?.height || 0, v?.fps || 0, flags);
  if (!ok) throw ioError || Error(error || 'Codec failed');
}

async function convert(task) {
  if (task.port) {
    if (!canSuspend) throw Error('Direct saving is unavailable in this worker.');
    port = task.port;
    try {
      await encodeOrRestore(task);
      postMessage({id: active, progress: {done:input.size, total:input.size, finishing:true}});
    } finally {
      port.close();
      port = null;
      key = null;
    }
    return;
  }
  if (!navigator.storage?.getDirectory) throw Error('This browser lacks origin-private file storage');
  await cleaned;
  const {quota, usage} = await navigator.storage.estimate();
  if (!Number.isFinite(quota - usage)) throw Error('Cannot determine available browser storage.');
  available = Math.max(0, quota - usage);
  const minimum = task.op === 'restore' ? describe().original : 10;
  if (minimum > available) throw Error(insufficient);
  const root = await navigator.storage.getDirectory();
  const write = async () => {
    try {
      return await writeOutput(task, root);
    } catch (e) {
      await root.removeEntry(task.dir, {recursive:true}).catch(() => {});
      if (e.name === 'QuotaExceededError') throw Error(insufficient);
      throw e;
    }
  };
  if (!navigator.locks) return write();
  return new Promise((resolve, reject) => {
    navigator.locks.request(task.dir, async () => {
      resolve(await write());
      await new Promise(() => {});
    }).catch(reject);
  });
}

async function writeOutput(task, root) {
  const dir = await root.getDirectoryHandle(task.dir, {create: true});
  const valid = new TextEncoder().encode(task.name).length <= 255 && !/^[.]+$|[\\/:*?"<>|]/.test(task.name);
  const file = await dir.getFileHandle(valid ? task.name : 'output', {create: true});
  if (!file.createSyncAccessHandle) throw Error('This browser lacks disk-backed worker output');
  disk = await file.createSyncAccessHandle();
  try {
    disk.truncate(0);
    await encodeOrRestore(task);
    disk.flush();
  } finally {
    disk.close();
    disk = null;
    key = null;
  }
  postMessage({id: active, progress: {done:input.size, total:input.size}});
  return file.getFile();
}

async function process(task) {
  active = task.id;
  await ready;
  if (task.key !== key) {
    key = null;
    input = task.file;
    bytesRead = 0;
    header = null;
    byteArchive = false;
    if (!input || !Number.isSafeInteger(input.size)) throw Error('Invalid input file');
    if (task.op === 'pack' || task.op === 'restore') return convert(task);
    const info = describe();
    key = task.key;
    if (task.op === 'inspect') return info;
  } else if (task.op === 'inspect') {
    return describe();
  } else if (task.op === 'pack' || task.op === 'restore') {
    return convert(task);
  }
  return call('fetch_bytes', BigInt(task.offset), task.length);
}

let queue = Promise.resolve();
onmessage = ({data}) => {
  queue = queue.then(() => process(data)).then(result => {
    postMessage({id:data.id, result, bytesRead, memory:wasm.memory.buffer.byteLength},
      result instanceof Uint8Array ? [result.buffer] : []);
  }).catch(err => {
    key = null;
    postMessage({id:data.id, error:err.message || String(err)});
  });
};

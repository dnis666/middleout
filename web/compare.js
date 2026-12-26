import { openMovie, createMuxer } from './movie.js';

const prefix = 'middleout-movie-';

async function codec() {
  const response = await fetch(new URL('./middleout.wasm', import.meta.url));
  if (!response.ok) throw Error('Could not load the video encoder.');
  return WebAssembly.compile(await response.arrayBuffer());
}

async function encoder(module, movie, mode, directory) {
  const io = {
    read_at: () => -1, write_at: () => -1, output() {},
    failure(ptr, length) {
      throw Error(new TextDecoder().decode(new Uint8Array(wasm.memory.buffer, ptr, length)));
    }
  };
  const {exports: wasm} = await WebAssembly.instantiate(module, {io});
  const ptr = wasm.avc_start(movie.width, movie.height, movie.frames, mode === 'on');
  if (!ptr) throw Error('This encoder requires 16-aligned frames up to 1280 × 720.');
  const file = await directory.getFileHandle(mode + '.mp4', {create:true});
  const handle = await file.createSyncAccessHandle();
  let mux;
  try {
    mux = createMuxer(movie, handle);
  } catch (error) {
    handle.close();
    throw error;
  }
  return {
    add(planes) {
      new Uint8Array(wasm.memory.buffer, ptr, planes.length).set(planes);
      const length = wasm.avc_frame();
      if (!length) throw Error('The lossless H.264 encoder rejected a frame.');
      mux.add(new Uint8Array(wasm.memory.buffer, wasm.avc_data(), length));
    },
    async finish() {
      await mux.finish();
      handle.flush();
      return {tried:wasm.avc_tried(), selected:wasm.avc_selected(), memory:wasm.memory.buffer.byteLength};
    },
    close() {
      handle.close();
      wasm.avc_close();
    },
    file
  };
}

async function copyFrame(frame, movie, planes, scratch) {
  const {width, height} = movie;
  if (frame.visibleRect.width !== width || frame.visibleRect.height !== height ||
      frame.displayWidth !== width || frame.displayHeight !== height ||
      frame.rotation || frame.flip) throw Error('The video dimensions or orientation changed.');
  if (frame.format !== 'NV12' && frame.format !== 'I420')
    throw Error('Comparison needs an 8-bit 4:2:0 decoder. This browser returned ' + (frame.format || 'an opaque frame') + '.');
  const p = width * height;
  const y = {offset:0, stride:width};
  if (frame.format === 'I420') {
    await frame.copyTo(planes, {layout:[y, {offset:p,stride:width/2}, {offset:p+p/4,stride:width/2}]});
  } else {
    await frame.copyTo(scratch, {layout:[y, {offset:p,stride:width}]});
    planes.set(scratch.subarray(0,p));
    for (let i=0; i<p/4; i++) {
      planes[p+i] = scratch[p+2*i];
      planes[p+p/4+i] = scratch[p+2*i+1];
    }
  }
}

async function decode(file, movie, encoders) {
  const {width, height, description, frames, samples} = movie;
  const profile = Array.from(description.subarray(1,4), b => b.toString(16).padStart(2,'0')).join('');
  const config = {codec:'avc1.'+profile, description, codedWidth:width, codedHeight:height, hardwareAcceleration:'prefer-software'};
  if (!(await VideoDecoder.isConfigSupported(config)).supported) {
    throw Error('This browser cannot decode this H.264 profile. Try the latest Google Chrome.');
  }
  let sent = 0, received = 0, failure, wake, flushing, finished = false;
  const ready = [];
  const decoder = new VideoDecoder({
    output(frame) { ready.push(frame); wake?.(); },
    error(error) { failure = error; wake?.(); }
  });
  const planes = new Uint8Array(width*height*3/2);
  const scratch = new Uint8Array(planes.length);
  let last = -Infinity;
  try {
    decoder.configure(config);
    while (received < frames) {
      while (!ready.length && sent < frames && sent - received < 24 && !failure) {
        const sample = samples[sent++];
        const data = await file.slice(sample.offset, sample.offset+sample.size).arrayBuffer();
        if (data.byteLength !== sample.size) throw Error('Incomplete input video sample.');
        decoder.decode(new EncodedVideoChunk({
          type:sample.key ? 'key' : 'delta', timestamp:Math.round(sample.pts*1e6/30), data
        }));
      }
      if (sent === frames && !flushing && !failure) {
        flushing = decoder.flush().then(() => { finished = true; }, e => { failure = e; }).finally(() => wake?.());
      }
      if (failure) throw failure;
      if (!ready.length) {
        if (finished) throw Error('Missing decoded video frames.');
        await new Promise((resolve,reject) => {
          const timer = setTimeout(() => reject(Error('The browser decoder stopped delivering frames.')), 30000);
          wake = () => { clearTimeout(timer); resolve(); };
        });
        wake = null;
        continue;
      }
      const frame = ready.shift();
      try {
        if (frame.timestamp !== Math.round(received*1e6/30)) throw Error('Unexpected frame order or timing.');
        await copyFrame(frame, movie, planes, scratch);
      } finally {
        frame.close();
      }
      for (const e of encoders) e.add(planes);
      received++;
      if (performance.now() - last >= 150 || received === frames) {
        last = performance.now();
        postMessage({done:received, total:frames});
      }
    }
    await flushing;
    if (failure) throw failure;
    if (sent !== frames || ready.length) throw Error('Unexpected decoded frame count.');
  } finally {
    if (decoder.state !== 'closed') decoder.close();
    for (const frame of ready) frame.close();
  }
}

async function run(file, dir) {
  if (!self.VideoDecoder || !self.EncodedVideoChunk) throw Error('Comparison requires WebCodecs. Try the latest Google Chrome.');
  if (!navigator.storage?.getDirectory || !self.FileSystemFileHandle?.prototype.createSyncAccessHandle)
    throw Error('Comparison needs private browser file storage. Use a regular browser window.');
  const movie = await openMovie(file);
  const root = await navigator.storage.getDirectory();
  if (navigator.locks) {
    for await (const name of root.keys()) {
      if (!/^middleout-movie-[0-9a-f-]{36}$/.test(name) || name === dir) continue;
      await navigator.locks.request(name, {ifAvailable:true}, async lock => {
        if (lock) await root.removeEntry(name,{recursive:true}).catch(() => {});
      });
    }
  }
  const directory = await root.getDirectoryHandle(dir,{create:true});
  const module = await codec();
  const encoders = [], stats = [];
  try {
    for (const mode of ['off','on']) encoders.push(await encoder(module,movie,mode,directory));
    await decode(file, movie, encoders);
    postMessage({finishing:true});
    for (const e of encoders) stats.push(await e.finish());
  } finally {
    for (const e of encoders) e.close();
  }
  const files = await Promise.all(encoders.map(e => e.file.getFile()));
  postMessage({files, stats, frames:movie.frames});
}

self.onmessage = async ({data:{file, id}}) => {
  const name = prefix + id;
  try {
    if (!navigator.locks) return await run(file,name);
    await navigator.locks.request(name, async () => {
      await run(file,name);
      await new Promise(() => {});
    });
  } catch (error) {
    postMessage({error:error.name === 'QuotaExceededError' ? 'Insufficient browser storage. Free some space and try again.' : error.message || 'Video comparison failed.'});
  }
};

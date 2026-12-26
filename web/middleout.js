export async function mediaReady() {
  const sw = navigator.serviceWorker;
  if (!sw) throw Error('Media playback needs a secure context with service workers');
  let timer, listener;
  try {
    const ready = async () => {
      const registration = await sw.ready;
      if (!sw.controller) await new Promise(resolve => {
        listener = resolve;
        sw.addEventListener('controllerchange', listener);
      });
      return registration;
    };
    return await Promise.race([ready(), new Promise((_, reject) => {
      timer = setTimeout(() => reject(Error('Media service worker unavailable')), 15000);
    })]);
  } finally {
    clearTimeout(timer);
    if (listener) sw.removeEventListener('controllerchange', listener);
  }
}

export class MiddleOut {
  #worker = new Worker(new URL('./worker.js', import.meta.url), {type:'module'});
  #pending = new Map();
  #files = new WeakMap();
  #dirs = [];
  #media = new Map();
  #id = 0;
  bytesRead = 0;
  memoryBytes = 0;

  constructor() {
    this.#worker.onmessage = ({data}) => {
      const job = this.#pending.get(data.id);
      if (!job) return;
      if (data.progress) return job.onProgress?.(data.progress);
      this.#pending.delete(data.id);
      if (data.error) return job.reject(Error(data.error));
      this.bytesRead = data.bytesRead;
      this.memoryBytes = data.memory;
      job.resolve(data.result);
    };
    this.#worker.onerror = e => this.close(e.message || 'Worker failed');
    navigator.serviceWorker?.addEventListener('message', this.#onRange);
  }

  #request(op, file, args = {}, onProgress) {
    if (!this.#worker) return Promise.reject(Error('Worker closed'));
    if (!this.#files.has(file)) this.#files.set(file, ++this.#id);
    const key = this.#files.get(file);
    const id = ++this.#id;
    return new Promise((resolve, reject) => {
      this.#pending.set(id, {resolve, reject, onProgress});
      this.#worker.postMessage({id, op, file, key, ...args}, args.port ? [args.port] : []);
    });
  }

  async #direct(op, file, video, destination, onProgress) {
    if (!WebAssembly.Suspending || !WebAssembly.promising)
      throw Error('Direct saving is unavailable in this browser. Use the download option.');
    const existing = await destination.getFile();
    if (file.name === existing.name && file.size === existing.size && file.lastModified === existing.lastModified)
      throw Error('Choose a different file to protect the original.');
    const writer = await destination.createWritable();
    const {port1, port2} = new MessageChannel();
    port1.onmessage = async ({data}) => {
      try {
        await writer.write(data);
        port1.postMessage(null);
      } catch (error) {
        port1.postMessage(error.name === 'QuotaExceededError' ? 'Insufficient disk space.' : error.message || 'Write failed');
      }
    };
    try {
      await this.#request(op, file, {video, port:port2}, onProgress);
      await writer.close();
      return await destination.getFile();
    } catch (error) {
      await writer.abort().catch(() => {});
      throw error;
    } finally {
      port1.close();
    }
  }

  async #convert(op, file, {onProgress, video, destination} = {}) {
    if (video && (![video.width,video.height,video.fps].every(n => Number.isInteger(n) && n>0 && n<=16384)
        || video.fps > 1000)) throw Error('Expected positive integer dimensions and frame rate up to 1000');
    if (destination) return this.#direct(op, file, video, destination, onProgress);
    const dir = 'middleout-output-' + crypto.randomUUID();
    this.#dirs.push(dir);
    const name = op === 'pack' ? file.name + '.mo' : file.name.replace(/\.mo$/i, '') || 'restored';
    return this.#request(op, file, {dir, name, video}, onProgress);
  }
  pack(file, options) { return this.#convert('pack', file, options); }
  restore(file, options) { return this.#convert('restore', file, options); }
  inspect(file) { return this.#request('inspect', file); }
  async frame(file, index) {
    if (!Number.isSafeInteger(index) || index < 0) throw RangeError('Invalid pair index');
    return this.#request('frame', file, {offset:index, length:0});
  }
  async read(file, offset, length) {
    if (!Number.isSafeInteger(offset) || offset < 0 || !Number.isInteger(length) || length<1 || length>1048576)
      throw RangeError('Invalid byte range');
    return this.#request('read', file, {offset, length});
  }

  async mediaURL(file, info) {
    const registration = await mediaReady();
    if (!this.#worker) throw Error('Worker closed');
    const token = crypto.randomUUID();
    this.#media.set(token, {file, info:info || await this.inspect(file)});
    return new URL('media/' + token, registration.scope).href;
  }
  #onRange = async ({data, ports}) => {
    if (data?.type !== 'middleout-range' || !this.#media.has(data.token)) return;
    const {file,info} = this.#media.get(data.token);
    try {
      if (!data.length) return ports[0].postMessage({total:info.original, mime:info.mime});
      const bytes = await this.read(file,data.offset,data.length);
      ports[0].postMessage(bytes,[bytes.buffer]);
    } catch (e) { ports[0].postMessage({error:e.message}); }
  };

  close(reason = 'Worker closed') {
    navigator.serviceWorker?.removeEventListener('message', this.#onRange);
    this.#worker?.terminate();
    this.#worker = null;
    for (const job of this.#pending.values()) job.reject(Error(reason));
    this.#pending.clear();
    this.#media.clear();
    for (const name of this.#dirs.splice(0)) {
      navigator.storage?.getDirectory?.().then(dir => dir.removeEntry(name,{recursive:true})).catch(() => {});
    }
  }
}

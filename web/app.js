import { MiddleOut, mediaReady } from './middleout.js';

const el = id => document.getElementById(id);
const pack = el('pack'), restore = el('restore'), save = el('save');
const status = el('status'), progress = el('progress'), media = el('media');
const stereo = el('stereo'), player = el('player');
const bytes = n => n.toLocaleString('en-US') + (n === 1 ? ' byte' : ' bytes');
const cancel = el('cancel'), direct = el('direct'), directOption = el('directOption');
const canSaveDirectly = typeof window.showSaveFilePicker === 'function' &&
  typeof WebAssembly.Suspending === 'function' && typeof WebAssembly.promising === 'function';
let active;

async function prepareOffline() {
  const badge = el('offline');
  try {
    await navigator.serviceWorker.register('./sw.js',{updateViaCache:'none'});
    await mediaReady();
    badge.textContent = 'Ready offline';
    badge.className = 'ready';
  } catch {
    badge.textContent = 'Offline access unavailable';
  }
}
prepareOffline();

function sizes(original, archive) {
  el('original').textContent = bytes(original);
  el('archive').textContent = archive == null ? '—' : bytes(archive);
  const change = el('change');
  const delta = archive - original;
  change.className = delta > 0 ? 'expanded' : delta < 0 ? 'saved' : '';
  if (archive == null) change.textContent = '—';
  else if (delta === 0) change.textContent = '0%';
  else if (!original) change.textContent = '+' + bytes(delta);
  else {
    const percentage = Math.abs(delta / original * 100);
    if (percentage < 0.005) change.textContent = (delta > 0 ? 'Up' : 'Down') + ' <0.01%';
    else if (delta < 0 && percentage >= 99.995 && archive) change.textContent = 'Down >99.99%';
    else change.textContent = (delta > 0 ? '+' : '-') + percentage.toFixed(2) + '%';
  }
}

const compare = el('compare'), compareProgress = el('compareProgress');
const compareStatus = el('compareStatus'), compareError = el('compareError');
const modes = ['off','on'];

function releaseComparison() {
  const job = active;
  if (!job?.comparison) return;
  const {worker, id} = job.comparison;
  job.comparison = null;
  worker.terminate();
  for (const mode of modes) {
    const video = el(mode+'Preview'), link = el(mode+'Save');
    video.pause();
    video.onerror = null;
    video.removeAttribute('src');
    video.load();
    if (link.hasAttribute('href')) URL.revokeObjectURL(link.href);
    link.removeAttribute('href');
  }
  navigator.storage?.getDirectory?.().then(dir =>
    dir.removeEntry('middleout-movie-'+id,{recursive:true})).catch(() => {});
}

function comparisonBusy(busy) {
  compare.hidden = busy;
  pack.disabled = busy;
  el('stopCompare').hidden = !busy;
  compareProgress.hidden = !busy;
}

function videoResults(job, {files,stats,frames}) {
  const {file} = job;
  const base = file.name.replace(/\.(mov|mp4|m4v)$/i,'');
  const percent = ratio => {
    const value = Math.abs(ratio*100);
    return value > 0 && value < 0.005 ? '<0.01%' : value.toFixed(2)+'%';
  };
  for (const [i,mode] of modes.entries()) {
    const output = files[i];
    const url = URL.createObjectURL(output.slice(0,output.size,'video/mp4'));
    const video = el(mode+'Preview'), save = el(mode+'Save');
    video.onerror = () => {
      if (job === active) compareError.textContent = 'This browser cannot preview the export. You can still download both MP4s.';
    };
    save.download = base+'.'+mode+'.mp4';
    save.href = video.src = url;
    el(mode+'Size').textContent = bytes(output.size);
    const change = el(mode+'Change');
    const delta = output.size-file.size;
    change.className = delta > 0 ? 'expanded' : '';
    change.textContent = delta ? percent(delta/file.size) + (delta>0 ? ' larger' : ' smaller') + ' than original' : 'Same size as original';
  }
  const saved = files[0].size-files[1].size;
  const message = el('comparisonSavings');
  message.className = saved<0 ? 'expanded' : '';
  message.textContent = saved === 0 ? 'OFF and ON produced the same size.' :
    (saved>0 ? 'ON saved ' : 'ON added ') + bytes(Math.abs(saved)) + ' (' + percent(saved/files[0].size) + ') compared with OFF.';
  el('vectors').textContent = 'ON selected ' + stats[1].selected.toLocaleString('en-US') + ' of ' +
    stats[1].tried.toLocaleString('en-US') + ' additional MiddleOut motion vectors.';
  compareStatus.textContent = 'Both exports ready · ' + frames.toLocaleString('en-US') + ' frames each';
  window.__middleoutCompare = {stats,frames};
  comparisonBusy(false);
  compare.hidden = true;
  el('results').hidden = false;
}

function compareVideo(job) {
  const id = crypto.randomUUID();
  const fail = message => {
    if (job!==active) return;
    releaseComparison();
    comparisonBusy(false);
    compareStatus.textContent = '';
    compareError.textContent = message + ' You can still create a .mo archive below.';
  };
  compareError.textContent = '';
  compareStatus.textContent = 'Checking video tracks…';
  compareProgress.removeAttribute('value');
  comparisonBusy(true);
  try {
    const worker = new Worker(new URL('./compare.js',import.meta.url),{type:'module'});
    job.comparison = {id,worker};
    worker.onmessage = ({data}) => {
      if (job!==active || job.comparison?.id!==id) return;
      if (data.error) return fail(data.error);
      if (data.files) return videoResults(job,data);
      if (data.finishing) {
        compareStatus.textContent = 'Finishing both MP4 files…';
        return;
      }
      compareProgress.max = data.total;
      compareProgress.value = data.done;
      compareStatus.textContent = 'Encoding OFF and ON · ' + Math.floor(100*data.done/data.total) +
        '% · Frame ' + data.done.toLocaleString('en-US') + ' of ' + data.total.toLocaleString('en-US');
    };
    worker.onerror = e => {
      if (job.comparison?.id===id) fail(e.message || 'Video worker unavailable.');
    };
    worker.postMessage({id,file:job.file});
  } catch (e) { fail(e.message); }
}

compare.onclick = () => compareVideo(active);
el('stopCompare').onclick = () => {
  releaseComparison();
  comparisonBusy(false);
  compareStatus.textContent = 'Comparison cancelled.';
};
for (const mode of modes) {
  el(mode+'Preview').onplay = () => el((mode==='on' ? 'off' : 'on')+'Preview').pause();
}

function clearSelection() {
  releaseComparison();
  delete window.__middleoutCompare;
  comparisonBusy(false);
  compare.disabled = false;
  compareStatus.textContent = compareError.textContent = '';
  el('movie').hidden = el('archiveHeading').hidden = el('results').hidden = true;
  active?.stop?.();
  el('play').onclick = el('pause').onclick = el('seek').oninput = null;
  el('left').width = el('right').width = 0;
  el('frame').textContent = el('time').textContent = '';
  media.onerror = null;
  media.removeAttribute('src');
  media.load();
  if (save.hasAttribute('href')) URL.revokeObjectURL(save.href);
  save.removeAttribute('href');
  active?.codec.close();
  active = null;
  delete player.dataset.frame;
  for (const node of [save, pack, restore, progress, cancel, directOption, el('options'), el('dimensions'), el('preview'), player, media]) {
    node.hidden = true;
  }
  el('error').textContent = el('playbackError').textContent = '';
  pack.disabled = restore.disabled = stereo.checked = el('fullSearch').checked = false;
}

async function select(file) {
  if (!file) return;
  clearSelection();
  document.body.classList.add('selected');
  el('tools').hidden = false;
  el('name').textContent = file.name;
  el('size').textContent = bytes(file.size);
  sizes(file.size);
  status.textContent = 'Checking file…';
  try {
    const job = active = {file, codec: new MiddleOut()};
    const signature = await file.slice(0, 4).text();
    if (job !== active) return;
    if (signature === 'MOUT') {
      try {
        job.info = await job.codec.inspect(file);
      } catch (error) {
        if (job !== active) return;
        el('error').textContent = 'Cannot open as a .mo archive. ' + error.message;
      }
    }
    if (job !== active) return;
    directOption.hidden = !canSaveDirectly;
    if (!job.info) {
      const movie = await file.slice(4,8).text() === 'ftyp' || /\.(mov|mp4|m4v)$/i.test(file.name);
      if (job !== active) return;
      el('movie').hidden = el('archiveHeading').hidden = !movie;
      el('options').hidden = pack.hidden = false;
      status.textContent = movie ? 'Save the complete original file as a .mo archive.' : 'PCM WAV is detected automatically.';
      return;
    }
    sizes(job.info.original, file.size);
    status.textContent = job.info.kind === 'file' ? 'No supported media detected. Ready to restore.' : 'Ready to restore';
    restore.hidden = false;
    if (['audio', 'video', 'stereo'].includes(job.info.kind)) preview(job);
  } catch (error) {
    if (active?.file === file || !active) {
      status.textContent = 'Cannot open this file';
      el('error').textContent = error.message;
    }
  }
}

function videoSettings(file) {
  const width = el('width').valueAsNumber;
  const height = el('height').valueAsNumber;
  const fps = el('fps').valueAsNumber;
  if (![width, height, fps].every(n => Number.isSafeInteger(n) && n > 0)) {
    throw new Error('Enter positive whole numbers for width, height and FPS.');
  }
  const pair = width * height * 6;
  if (!file.size || !Number.isSafeInteger(pair) || file.size % pair !== 0) {
    throw new Error('The file must contain whole stereo RGB24 pairs at these dimensions.');
  }
  return {width, height, fps, fullSearch: el('fullSearch').checked};
}

async function run(job) {
  const {file, codec, info} = job;
  const action = info ? restore : pack;
  const label = info ? 'Restoring' : 'Compressing';
  const base = file.name.replace(/\.mo$/i, '') || 'restored';
  const name = info ? (info.name || (info.kind === 'stereo' && !base.includes('.') ? base + '.rgb' : base)) : file.name + '.mo';
  const onProgress = ({done, total, finishing}) => {
    if (job !== active) return;
    if (finishing) cancel.hidden = true;
    if (!total) return;
    progress.max = total;
    progress.value = done;
    status.textContent = label + ' · ' + Math.floor(done / total * 100) + '%';
  };
  el('error').textContent = '';
  compare.disabled = true;
  action.disabled = true;
  directOption.hidden = el('options').hidden = true;
  progress.removeAttribute('value');
  progress.hidden = false;
  status.textContent = label + '…';
  try {
    if (player.hasAttribute('data-frame')) job.stop?.();
    media.pause();
    const video = !info && stereo.checked ? videoSettings(file) : undefined;
    const destination = canSaveDirectly && direct.checked
      ? await window.showSaveFilePicker({suggestedName:name})
      : undefined;
    if (job !== active) return;
    cancel.hidden = false;
    const output = info
      ? await codec.restore(file, {onProgress, destination})
      : await codec.pack(file, {video, onProgress, destination});
    if (job !== active) return;
    window.__middleoutMemory = codec.memoryBytes;
    sizes(info ? output.size : file.size, info ? file.size : output.size);
    action.hidden = true;
    if (destination) {
      status.textContent = (info ? 'Restored and saved to ' : 'Saved to ') + output.name;
    } else {
      save.href = URL.createObjectURL(output);
      save.download = name;
      save.textContent = info ? 'Save restored file' : 'Save .mo';
      save.hidden = false;
      status.textContent = info ? 'Restored and verified' : 'Archive ready';
    }
  } catch (error) {
    if (job !== active) return;
    if (error.name === 'AbortError') {
      status.textContent = 'Cancelled';
    } else {
      status.textContent = info ? 'Restore failed' : 'Compression failed';
      el('error').textContent = error.name === 'QuotaExceededError' ? 'Insufficient disk space.' : error.message;
    }
    directOption.hidden = !canSaveDirectly;
    el('options').hidden = !!info;
  } finally {
    if (job === active) {
      cancel.hidden = progress.hidden = true;
      action.disabled = compare.disabled = false;
    }
  }
}

el('file').onchange = event => {
  select(event.target.files[0]);
  event.target.value = '';
};
window.addEventListener('pagehide', event => {
  if (!event.persisted) { releaseComparison(); active?.codec.close(); }
});
window.addEventListener('dragover', event => {
  event.preventDefault();
  document.body.classList.add('dragging');
});
window.addEventListener('dragleave', event => {
  if (!event.relatedTarget) document.body.classList.remove('dragging');
});
window.addEventListener('drop', event => {
  event.preventDefault();
  document.body.classList.remove('dragging');
  select(event.dataTransfer.files[0]);
});
stereo.onchange = () => {
  el('dimensions').hidden = !stereo.checked;
  status.textContent = stereo.checked ? 'Raw stereo RGB24 selected' : 'PCM WAV is detected automatically.';
};
pack.onclick = restore.onclick = () => run(active);
cancel.onclick = async () => {
  const {file} = active;
  const raw = stereo.checked, full = el('fullSearch').checked;
  await select(file);
  if (active?.file !== file) return;
  stereo.checked = raw;
  el('fullSearch').checked = full;
  el('dimensions').hidden = !raw;
  status.textContent = 'Cancelled';
};

async function preview(job) {
  const {file, info, codec} = job;
  const failed = message => {
    if (job === active) el('playbackError').textContent = 'Playback unavailable. ' + message;
  };
  el('preview').hidden = false;
  try {
    if (info.kind === 'stereo') {
      job.stop = stereoPlayer(info, async index => {
        const frame = await codec.frame(file, index);
        if (job === active) {
          window.__middleoutBytesRead = codec.bytesRead;
          window.__middleoutMemory = codec.memoryBytes;
        }
        return frame;
      }, failed);
    } else {
      const url = await codec.mediaURL(file, info);
      if (job !== active) return;
      media.className = info.kind;
      media.onerror = () => failed('The browser could not play this format.');
      media.hidden = false;
      media.src = url;
    }
  } catch (error) {
    failed(error.message);
  }
}

function stereoPlayer({width, height, frames, fps}, readFrame, failed) {
  const play = el('play'), pause = el('pause'), seek = el('seek');
  const contexts = ['left', 'right'].map(id => {
    const canvas = el(id);
    canvas.width = width;
    canvas.height = height;
    return canvas.getContext('2d', {alpha: false});
  });
  const pixels = contexts[0].createImageData(width, height);
  pixels.data.fill(255);
  const clock = index => {
    const seconds = index / fps;
    return Math.floor(seconds / 60) + ':' + (seconds % 60).toFixed(2).padStart(5, '0');
  };
  let session, reading = false, shown = -1;
  player.hidden = false;
  seek.max = frames - 1;
  seek.value = 0;

  function draw({index, rgb}) {
    if (rgb.length !== width * height * 6) throw new Error('Incomplete stereo frame.');
    let src = 0;
    const rgba = pixels.data;
    for (const ctx of contexts) {
      for (let dst = 0; dst < rgba.length; dst += 4) {
        rgba[dst] = rgb[src++];
        rgba[dst + 1] = rgb[src++];
        rgba[dst + 2] = rgb[src++];
      }
      ctx.putImageData(pixels, 0, 0);
    }
    shown = index;
    seek.value = index;
    el('frame').textContent = 'Frame ' + index;
    el('time').textContent = clock(index) + ' / ' + clock(frames);
    player.dataset.frame = index;
  }

  function stop() {
    if (session) cancelAnimationFrame(session.tick);
    session = null;
    if (shown >= 0) seek.value = shown;
    play.disabled = shown < 0 || frames === 1;
    pause.disabled = true;
  }

  async function fill() {
    const s = session;
    if (!s || reading || s.next >= s.limit || s.queue.length >= 3) return;
    reading = true;
    try {
      const index = s.next++;
      const rgb = await readFrame(index);
      if (s !== session) return;
      s.queue.push({index, rgb});
      if (!s.tick) s.tick = requestAnimationFrame(now => present(s, now));
    } catch (error) {
      if (s === session) {
        stop();
        failed(error.message);
      }
    } finally {
      reading = false;
      fill();
    }
  }

  function present(s, now) {
    if (s !== session) return;
    s.tick = 0;
    if (now >= s.due) {
      try { draw(s.queue.shift()); } catch (error) {
        stop();
        return failed(error.message);
      }
      if (!s.playing || shown === frames - 1) return stop();
      s.due = Math.max((s.due || now) + 1000 / fps, now + 500 / fps);
      fill();
    }
    if (s.queue.length) s.tick = requestAnimationFrame(t => present(s, t));
  }

  function start(index, playing) {
    stop();
    if (shown === index && !playing) return;
    session = {
      playing, queue: [], next: index === shown ? index + 1 : index,
      limit: playing ? frames : index + 1,
      due: index === shown ? performance.now() + 1000 / fps : 0,
    };
    play.disabled = playing || shown < 0;
    pause.disabled = !playing;
    seek.value = index;
    fill();
  }

  play.onclick = () => start(shown === frames - 1 ? 0 : Number(seek.value), true);
  pause.onclick = stop;
  seek.oninput = () => start(Number(seek.value), !!session?.playing);
  start(0, false);
  return stop;
}

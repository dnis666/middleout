const scope = self.registration.scope;
const prefix = 'middleout-assets-' + scope + '-';
const cacheName = prefix + 'ASSET_DIGEST';
const assets = ['./','index.html','style.css','app.js','middleout.js','worker.js','middleout.wasm','movie.js','compare.js','logo.png','favicon.svg','manifest.webmanifest'];
self.addEventListener('install', event => event.waitUntil((async () => {
  const cache = await caches.open(cacheName);
  await cache.addAll(assets.map(name => new Request(new URL(name,scope), {cache:'reload'})));
  await self.skipWaiting();
})()));
self.addEventListener('activate', event => event.waitUntil((async () => {
  const old = (await caches.keys()).filter(name => name.startsWith(prefix) && name !== cacheName);
  await Promise.all(old.map(name => caches.delete(name)));
  await self.clients.claim();
})()));

function request(client, token, offset, length) {
  return new Promise((resolve, reject) => {
    const channel = new MessageChannel();
    const timer = setTimeout(() => {
      channel.port1.close();
      reject(Error('No active archive'));
    }, 30000);
    channel.port1.onmessage = ({data}) => {
      channel.port1.close();
      clearTimeout(timer);
      if (data.error) reject(Error(data.error));
      else resolve(data);
    };
    client.postMessage({type:'middleout-range', token, offset, length}, [channel.port2]);
  });
}

async function media(event, token) {
  const client = await self.clients.get(event.clientId);
  if (!client) return new Response(null,{status:404});
  const {total,mime} = await request(client,token,0,0);
  const range = event.request.headers.get('range');
  const match = range?.match(/^bytes=(\d*)-(\d*)$/);
  let from = 0, end = total;
  if (match) {
    from = match[1] ? Number(match[1]) : Math.max(0,total-Number(match[2]));
    if (match[1] && match[2]) end = Math.min(end, Number(match[2])+1);
  }
  if ((range && !match) || from >= end) {
    return new Response(null,{status:416,headers:{'Content-Range':'bytes */'+total}});
  }
  const headers = {
    'Content-Type':mime, 'Content-Length':String(end-from),
    'Accept-Ranges':'bytes', 'Cache-Control':'no-store'
  };
  if (match) headers['Content-Range'] = 'bytes '+from+'-'+(end-1)+'/'+total;
  let stopped = false;
  const body = event.request.method === 'HEAD' ? null : new ReadableStream({
    async pull(controller) {
      const n = Math.min(end-from,262144);
      const data = await request(client,token,from,n);
      if (stopped) return;
      if (data.byteLength !== n) throw Error('Short decoded media range');
      controller.enqueue(data);
      from += n;
      if (from === end) controller.close();
    },
    cancel() { stopped = true; }
  });
  return new Response(body,{status:match ? 206 : 200, headers});
}

self.addEventListener('fetch', event => {
  const url = new URL(event.request.url);
  if (!url.href.startsWith(scope)) return;
  const path = url.href.slice(scope.length);
  if (path.startsWith('media/')) {
    event.respondWith(media(event,path.slice(6)));
  } else if (event.request.method === 'GET') {
    event.respondWith(caches.open(cacheName).then(async c =>
      (await c.match(event.request,{ignoreSearch:true})) || fetch(event.request)));
  }
});

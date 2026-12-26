from functools import partial
import base64
import hashlib
import http.server
import os
from pathlib import Path
import ssl
import subprocess
import tempfile

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    site = root / 'www'
    site.mkdir()
    build = Path(os.environ.get('MIDDLEOUT_DIST', 'dist')).resolve(strict=True)
    (site / 'middleout').symlink_to(build, target_is_directory=True)
    cert, key = root/'cert.pem', root/'key.pem'
    subprocess.run(['openssl','req','-x509','-newkey','rsa:2048','-nodes',
                    '-days','1','-subj','/CN=localhost','-keyout',key,'-out',cert],
                   check=True,stderr=subprocess.DEVNULL)
    handler = partial(http.server.SimpleHTTPRequestHandler, directory=site)
    httpd = http.server.ThreadingHTTPServer(('127.0.0.1',0), handler)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert, key)
    httpd.socket = ctx.wrap_socket(httpd.socket, server_side=True)
    public = subprocess.check_output(['openssl','x509','-in',cert,'-pubkey','-noout'])
    der = subprocess.check_output(['openssl','pkey','-pubin','-outform','der'],input=public)
    pin = base64.b64encode(hashlib.sha256(der).digest()).decode()
    print(f'https://127.0.0.1:{httpd.server_port}/middleout/ {pin}', flush=True)
    httpd.serve_forever()

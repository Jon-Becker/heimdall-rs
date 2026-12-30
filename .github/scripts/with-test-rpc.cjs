// Keep the live integration tests running when a repository key is missing or revoked.
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { createServer } = require('node:http');
const { setTimeout: delay } = require('node:timers/promises');

const publicRpc = 'https://eth.drpc.org';
const headers = { 'content-type': 'application/json' };

async function needsPublicRpc(url, request = fetch) {
  if (!url || url === publicRpc) return true;
  if (!/^https?:\/\//i.test(url)) return false;

  // Only switch on rejected credentials. Let the tests expose other provider failures.
  try {
    const response = await request(url, {
      method: 'POST', headers, redirect: 'error', signal: AbortSignal.timeout(10000),
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'eth_chainId', params: [] }),
    });
    await response.body?.cancel();
    return response.status === 401 || response.status === 403;
  } catch {
    return false;
  }
}

// Even a single creation-block lookup makes a burst of historical eth_getCode calls.
// Space requests to the public service without caching or synthesizing any RPC results.
function publicRelay(request = fetch) {
  let next = 0;
  return createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/') return res.writeHead(404).end();
    try {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      const now = Date.now();
      const start = Math.max(now, next);
      next = start + 1000;
      if (start > now) await delay(start - now);
      const response = await request(publicRpc, {
        method: 'POST', headers, redirect: 'error', signal: AbortSignal.timeout(30000),
        body: Buffer.concat(chunks),
      });
      const body = Buffer.from(await response.arrayBuffer());
      res.writeHead(response.status, headers).end(body);
    } catch {
      res.writeHead(502).end();
    }
  });
}

async function run(command, args) {
  const env = { ...process.env };
  let relay;
  try {
    if (await needsPublicRpc(env.RPC_URL)) {
      if (env.RPC_URL) console.warn('::warning::Using the public Ethereum RPC for integration tests.');
      relay = publicRelay().listen(0, '127.0.0.1');
      await once(relay, 'listening');
      env.RPC_URL = `http://127.0.0.1:${relay.address().port}`;
      env.NEXTEST_TEST_THREADS = env.RUST_TEST_THREADS = '1';
    }
    const child = spawn(command, args, { env, stdio: 'inherit' });
    const [status] = await once(child, 'exit');
    process.exitCode = status ?? 1;
  } finally {
    relay?.close();
  }
}

if (require.main === module) run(process.argv[2], process.argv.slice(3));
module.exports = { needsPublicRpc, publicRelay };

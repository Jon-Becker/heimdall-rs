const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const { once } = require('node:events');
const { test } = require('node:test');
const { needsPublicRpc, publicRelay } = require('../scripts/with-test-rpc.cjs');

test('only missing and rejected keys use the public provider', async () => {
  const endpoint = 'https://example.invalid/private-key';
  assert.equal(await needsPublicRpc(''), true);
  assert.equal(await needsPublicRpc('https://eth.drpc.org'), true);
  for (const status of [200, 401, 403, 429, 500]) {
    const fallback = await needsPublicRpc(endpoint, async (url, options) => {
      assert.equal(url, endpoint);
      assert.equal(JSON.parse(options.body).method, 'eth_chainId');
      assert.equal(options.redirect, 'error');
      return new Response('{}', { status });
    });
    assert.equal(fallback, [401, 403].includes(status));
  }
  assert.equal(await needsPublicRpc(endpoint, async () => { throw new Error('offline'); }), false);
});

test('public calls are paced, preserve the payload and surface failures', async (t) => {
  const calls = [];
  const relay = publicRelay(async (url, { body, headers }) => {
    calls.push({ url, body: body.toString(), headers, time: Date.now() });
    if (calls.length === 2) throw new Error('offline');
    return new Response('{"error":"rate limited"}', { status: 429 });
  }).listen(0, '127.0.0.1');
  t.after(() => relay.close());
  await once(relay, 'listening');
  const url = `http://127.0.0.1:${relay.address().port}`;
  const body = '{"jsonrpc":"2.0","method":"eth_blockNumber","params":[],"id":3}';
  const send = () => fetch(url, { method: 'POST', body, headers: { authorization: 'private' } });
  const first = await send();
  assert.equal(first.status, 429);
  assert.equal(await first.text(), '{"error":"rate limited"}');
  assert.equal((await send()).status, 502);
  assert.equal(calls.length, 2);
  assert.ok(calls[1].time - calls[0].time >= 950);
  assert.equal(calls[0].url, 'https://eth.drpc.org');
  assert.equal(calls[0].body, body);
  assert.deepEqual(calls[0].headers, { 'content-type': 'application/json' });
});

test('the wrapper preserves the exit status of failing tests', () => {
  const wrapper = require.resolve('../scripts/with-test-rpc.cjs');
  const result = spawnSync(process.execPath, [wrapper, process.execPath, '-e', 'process.exit(17)'],
    { env: { ...process.env, RPC_URL: '' } });
  assert.equal(result.status, 17);
});

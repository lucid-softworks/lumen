const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');

async function destroyStdin(withWrite) {
  const child = spawn(process.execPath, ['-e', `
    process.stdin.on('end', () => console.log('eof'));
    setTimeout(() => process.stdin.resume(), 100);
  `]);
  const watchdog = setTimeout(() => child.kill(), 10000);
  const events = [];
  const endResults = [];
  let writeCallbacks = 0;
  let output = '';
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', chunk => { output += chunk; });
  child.stdin.on('finish', () => events.push('finish'));
  child.stdin.on('close', () => events.push('close'));
  const closed = new Promise(resolve => child.on('close', resolve));

  if (withWrite) {
    child.stdin.write(Buffer.alloc(512 * 1024), () => { writeCallbacks++; });
    // Let Lumen's deferred dispatch hand the write to the native pipe.
    await new Promise(resolve => queueMicrotask(resolve));
  }
  child.stdin.end(error => { endResults.push(error?.code ?? 'success'); });
  child.stdin.destroy();
  child.stdin.destroy();

  const code = await closed;
  clearTimeout(watchdog);
  assert.equal(code, 0);
  assert.equal(output.trim(), 'eof');
  assert.deepEqual(events, ['close']);
  assert.equal(writeCallbacks, withWrite ? 1 : 0);
  assert.equal(endResults.length, 1);
  if (!withWrite) assert.deepEqual(endResults, ['ERR_STREAM_DESTROYED']);
}

(async () => {
  await destroyStdin(false);
  await destroyStdin(true);
})().catch(error => {
  console.error(error);
  process.exitCode = 1;
});

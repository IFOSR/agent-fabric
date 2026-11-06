import { EventEmitter } from 'node:events';
import { PassThrough, Writable } from 'node:stream';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { PiRuntimeManager } from '../src/pi/runtime';
import type { RuntimeHost } from '../src/core/ports';
import { safeFetch } from '../src/web/ssrf';

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); vi.useRealTimers(); });

async function runtimeFixture() {
  const child = new EventEmitter() as any;
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.stdin = new Writable({ write(chunk, _encoding, callback) {
    const record = JSON.parse(chunk.toString());
    if (record.type !== 'extension_ui_response') queueMicrotask(() => child.stdout.write(JSON.stringify({ type: 'response', id: record.id, success: true }) + '\n'));
    callback();
  } });
  const host = {
    buildLaunch: vi.fn().mockResolvedValue({}), audit: vi.fn().mockResolvedValue(undefined),
    onStalled: vi.fn().mockResolvedValue(undefined), onRunStart: vi.fn().mockResolvedValue(undefined),
    onDialogRequest: vi.fn().mockResolvedValue(undefined), onSettled: vi.fn().mockResolvedValue(undefined),
    onAssistantDelta: vi.fn(), onRuntimeToolEvent: vi.fn().mockResolvedValue(undefined),
  } as unknown as RuntimeHost;
  const runtime = new PiRuntimeManager({ host, backend: { spawn: () => child, stop: async () => {} }, inactivityTimeoutSeconds: 10, startupTimeoutMs: 1000, stopGraceMs: 1000 });
  await runtime.startExecution('test');
  const emit = (record: object) => child.stdout.write(JSON.stringify(record) + '\n');
  return { runtime, host, emit };
}

describe('progress-aware execution lifetime', () => {
  it('does not expire idle sessions or human waits, and resets on actual progress', async () => {
    vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
    const { runtime, host, emit } = await runtimeFixture();
    const abort = vi.spyOn(runtime, 'abort');
    await vi.advanceTimersByTimeAsync(60_000);
    expect(abort).not.toHaveBeenCalled();
    await runtime.prompt('test', 'continue');
    emit({ type: 'extension_ui_request', id: 'question', method: 'input' });
    await vi.advanceTimersByTimeAsync(100_000);
    expect(abort).not.toHaveBeenCalled();
    await runtime.respondDialog('test', 'question', { value: 'confirmed' });
    for (let i = 0; i < 5; i++) {
      await vi.advanceTimersByTimeAsync(9000);
      emit({ type: 'message_update', assistantMessageEvent: { type: 'text_delta', delta: 'progress' } });
    }
    expect(abort).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(20_000);
    expect(abort).toHaveBeenCalledOnce();
    expect(host.onStalled).toHaveBeenCalledWith('test');
  });
});

describe('bounded network operations without research quotas', () => {
  it('retries transient HTTP failures and permits larger PDFs while enforcing file boundaries', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const fetch = vi.fn().mockResolvedValueOnce(new Response('busy', { status: 503 })).mockResolvedValueOnce(new Response('x'.repeat(50), { headers: { 'content-type': 'application/pdf' } }));
    vi.stubGlobal('fetch', fetch);
    const pending = safeFetch('https://8.8.8.8/report.pdf', { timeoutMs: 10000, maxBytes: 20, maxPdfBytes: 100 });
    await vi.advanceTimersByTimeAsync(501);
    expect((await pending).bytes.length).toBe(50);
    expect(fetch).toHaveBeenCalledTimes(2);
    fetch.mockResolvedValue(new Response('x'.repeat(50), { headers: { 'content-type': 'text/html' } }));
    await expect(safeFetch('https://8.8.8.8/page', { timeoutMs: 10000, maxBytes: 20, maxPdfBytes: 100 })).rejects.toThrow('exceeds 20');
    expect(fetch).toHaveBeenCalledTimes(3);
  });

  it('does not retry permanent failures or follow a redirect into a private address', async () => {
    const fetch = vi.fn().mockResolvedValueOnce(new Response('missing', { status: 404 }));
    vi.stubGlobal('fetch', fetch);
    expect((await safeFetch('https://8.8.8.8/missing', { timeoutMs: 1000, maxBytes: 100 })).status).toBe(404);
    expect(fetch).toHaveBeenCalledTimes(1);
    fetch.mockResolvedValueOnce(new Response(null, { status: 302, headers: { location: 'http://127.0.0.1/internal' } }));
    await expect(safeFetch('https://8.8.8.8/redirect', { timeoutMs: 1000, maxBytes: 100 })).rejects.toThrow('private');
    expect(fetch).toHaveBeenCalledTimes(2);
  });
});

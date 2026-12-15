import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createSessionImageLoader } from './imageLoader';

const createObjectURL = vi.fn(() => 'blob:haijiawe-image');
const revokeObjectURL = vi.fn();
const originalCreate = URL.createObjectURL;
const originalRevoke = URL.revokeObjectURL;

beforeEach(() => {
  createObjectURL.mockClear();
  revokeObjectURL.mockClear();
  Object.defineProperty(URL, 'createObjectURL', { configurable: true, value: createObjectURL });
  Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, value: revokeObjectURL });
});

afterEach(() => {
  vi.unstubAllGlobals();
  Object.defineProperty(URL, 'createObjectURL', { configurable: true, value: originalCreate });
  Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, value: originalRevoke });
});

const okResponse = {
  ok: true,
  status: 200,
  blob: async () => new Blob(['png'], { type: 'image/png' }),
} as unknown as Response;

function image(id = 'a'.repeat(32)) {
  return { id, mimeType: 'image/png', name: 'shot.png' };
}

describe('createSessionImageLoader', () => {
  it('fetches a logged attachment once, with the session token and no URL token', async () => {
    const fetchMock = vi.fn(async () => okResponse);
    vi.stubGlobal('fetch', fetchMock);
    const loader = createSessionImageLoader({
      sessionId: 's/one',
      token: 'tok',
      baseUrl: 'http://127.0.0.1:9642',
    });

    await expect(loader.load(image())).resolves.toBe('blob:haijiawe-image');
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe(`http://127.0.0.1:9642/api/sessions/s%2Fone/attachments/${'a'.repeat(32)}`);
    expect((init.headers as Record<string, string>)['Authorization']).toBe('Bearer tok');
    expect(url).not.toContain('token');

    // A second read of the same id is served from the loader's own cache.
    await expect(loader.load(image())).resolves.toBe('blob:haijiawe-image');
    expect(fetchMock).toHaveBeenCalledTimes(1);

    loader.dispose();
    expect(revokeObjectURL).toHaveBeenCalledWith('blob:haijiawe-image');
  });

  it('rejects an image without an id and never calls fetch', async () => {
    const fetchMock = vi.fn();
    vi.stubGlobal('fetch', fetchMock);
    const loader = createSessionImageLoader({ sessionId: 's', token: '' });
    await expect(loader.load({ mimeType: 'image/png', name: 'orphan.png' })).rejects.toThrow(
      '没有可读取的附件 id',
    );
    expect(fetchMock).not.toHaveBeenCalled();
    loader.dispose();
  });

  it('drops a failed request from the cache so a retry can work', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce({ ok: false, status: 404 } as unknown as Response)
      .mockResolvedValueOnce(okResponse);
    vi.stubGlobal('fetch', fetchMock);
    const loader = createSessionImageLoader({ sessionId: 's', token: '' });

    await expect(loader.load(image())).rejects.toThrow('HTTP 404');
    await expect(loader.load(image())).resolves.toBe('blob:haijiawe-image');
    expect(fetchMock).toHaveBeenCalledTimes(2);
    loader.dispose();
  });
});

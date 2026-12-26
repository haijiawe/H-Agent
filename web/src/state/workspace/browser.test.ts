import { beforeEach, describe, expect, it } from 'vitest';
import {
  EMPTY_BROWSER_HISTORY,
  browserHostOf,
  canGoBack,
  canGoForward,
  currentBrowserUrl,
  normalizeBrowserUrl,
  pushBrowserUrl,
  readBrowserUrl,
  stepBrowserHistory,
  writeBrowserUrl,
} from './browser';

beforeEach(() => {
  window.localStorage.clear();
});

describe('normalizeBrowserUrl', () => {
  it('keeps http(s) and fills a scheme for bare hosts', () => {
    expect(normalizeBrowserUrl('http://127.0.0.1:9642/healthz')).toBe(
      'http://127.0.0.1:9642/healthz',
    );
    expect(normalizeBrowserUrl('localhost:5173')).toBe('http://localhost:5173/');
    expect(normalizeBrowserUrl('192.168.1.20:8080/app')).toBe('http://192.168.1.20:8080/app');
    expect(normalizeBrowserUrl('example.com/docs')).toBe('https://example.com/docs');
  });

  it('accepts a loopback IPv6 host without turning its colon into a scheme', () => {
    expect(normalizeBrowserUrl('[::1]:5173')).toBe('http://[::1]:5173/');
  });

  it('refuses schemes that execute or read local files', () => {
    expect(normalizeBrowserUrl('javascript:alert(1)')).toBeNull();
    expect(normalizeBrowserUrl('data:text/html,<h1>x</h1>')).toBeNull();
    expect(normalizeBrowserUrl('file:///C:/secret.txt')).toBeNull();
    expect(normalizeBrowserUrl('ftp://example.com/file')).toBeNull();
    expect(normalizeBrowserUrl('')).toBeNull();
  });

  it('refuses credentials in the URL instead of showing a misleading host', () => {
    expect(normalizeBrowserUrl('https://user:pass@example.com/')).toBeNull();
  });

  it('refuses the host application origin so a sandboxed frame can never share its origin', () => {
    const host = window.location.origin;
    expect(host).not.toBe('null');
    expect(normalizeBrowserUrl(`${host}/`)).toBeNull();
    expect(normalizeBrowserUrl(`${host}/?token=secret#/settings`)).toBeNull();
    expect(normalizeBrowserUrl('https://example.com/')).not.toBeNull();
  });
});

describe('browser history', () => {
  it('pushes a new address and steps back and forward without losing the tail', () => {
    const one = pushBrowserUrl(EMPTY_BROWSER_HISTORY, 'https://a.example/');
    const two = pushBrowserUrl(one, 'https://b.example/');
    expect(currentBrowserUrl(two)).toBe('https://b.example/');
    expect(canGoBack(two)).toBe(true);
    expect(canGoForward(two)).toBe(false);

    const back = stepBrowserHistory(two, -1);
    expect(currentBrowserUrl(back)).toBe('https://a.example/');
    expect(canGoForward(back)).toBe(true);

    // 从后退位置提交新地址：前进那条被截掉，不会出现两条未来。
    const three = pushBrowserUrl(back, 'https://c.example/');
    expect(three.entries).toEqual(['https://a.example/', 'https://c.example/']);
    expect(three.index).toBe(1);
  });

  it('does not duplicate the current address', () => {
    const one = pushBrowserUrl(EMPTY_BROWSER_HISTORY, 'https://a.example/');
    expect(pushBrowserUrl(one, 'https://a.example/')).toBe(one);
  });

  it('reports the host with its port, not the whole URL', () => {
    expect(browserHostOf('http://127.0.0.1:5173/path?q=1')).toBe('127.0.0.1:5173');
  });
});

describe('per-session URL memory', () => {
  it('remembers the last URL per session and ignores a bad value', () => {
    writeBrowserUrl('s1', 'http://127.0.0.1:5173/');
    writeBrowserUrl('s2', 'https://example.com/');
    expect(readBrowserUrl('s1')).toBe('http://127.0.0.1:5173/');
    expect(readBrowserUrl('s2')).toBe('https://example.com/');

    window.localStorage.setItem('h-agent.browser.s3', 'javascript:alert(1)');
    expect(readBrowserUrl('s3')).toBeNull();
  });
});

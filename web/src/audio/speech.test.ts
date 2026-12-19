import { describe, expect, it } from 'vitest';
import { segmentSpeech, speechText } from './speech';

describe('speechText', () => {
  it('keeps readable prose and drops code, tables, images, and long formulas', () => {
    const markdown = [
      '# Title',
      '',
      'Some **bold** text and a [link](https://example.com/page) with `inline code` and $x+1$.',
      '',
      '```ts',
      'const secret = 1;',
      '```',
      '',
      '| name | value |',
      '| --- | --- |',
      '| alpha | 1 |',
      '',
      '![diagram](https://example.com/a.png)',
      '',
      '- first item',
      '1. second item',
      '',
      'Long math $a+b+c+d+e+f+g+h+i+j+k+l+m+n$ end.',
      '',
      'Footnote[^1] here.',
      '',
      '[^1]: hidden footnote text',
    ].join('\n');
    const spoken = speechText(markdown);
    expect(spoken).toContain('Title');
    expect(spoken).toContain('Some bold text and a link with inline code and x+1.');
    expect(spoken).toContain('first item');
    expect(spoken).toContain('second item');
    expect(spoken).toContain('Long math end.');
    expect(spoken).toContain('Footnote here.');
    expect(spoken).not.toContain('secret');
    expect(spoken).not.toContain('alpha');
    expect(spoken).not.toContain('diagram');
    expect(spoken).not.toContain('hidden footnote');
    expect(spoken).not.toContain('**');
    expect(spoken).not.toContain('https://example.com/page');
  });

  it('removes HTML tags but keeps autolink addresses', () => {
    const spoken = speechText('<div>Hello <b>world</b></div> <https://example.org/x>');
    expect(spoken).toBe('Hello world https://example.org/x');
  });
});

describe('segmentSpeech', () => {
  it('respects maxCharacters and keeps sequential segments', () => {
    const source = Array.from({ length: 30 }, (_, index) => `第${index}句内容。`).join('');
    const segments = segmentSpeech(source, { maxCharacters: 50, targetMs: 30_000 });
    expect(segments.length).toBeGreaterThan(1);
    segments.forEach((segment, index) => {
      expect(segment.seq).toBe(index);
      expect(segment.text.length).toBeLessThanOrEqual(50);
      expect(segment.estimatedMs).toBeGreaterThan(0);
    });
    expect(segments[0]?.text).toContain('第0句');
    expect(segments[segments.length - 1]?.text).toContain('第29句');
  });

  it('hard-splits a long run without sentence punctuation', () => {
    const segments = segmentSpeech('a'.repeat(250), { maxCharacters: 80, targetMs: 30_000 });
    expect(segments.length).toBeGreaterThan(1);
    for (const segment of segments) expect(segment.text.length).toBeLessThanOrEqual(80);
  });

  it('keeps spaces between English sentence units and respects targetMs', () => {
    const one = segmentSpeech('Hello world. Second sentence.', { maxCharacters: 100, targetMs: 30_000 });
    expect(one.map((segment) => segment.text).join('')).toBe('Hello world. Second sentence.');
    const many = segmentSpeech('Sentence one. '.repeat(20), { maxCharacters: 5000, targetMs: 5_000 });
    expect(many.length).toBeGreaterThan(1);
    expect(many.every((segment) => segment.estimatedMs <= 5_000 || segment.seq === 0)).toBe(true);
  });

  it('returns no segments for empty text', () => {
    expect(segmentSpeech('   ')).toEqual([]);
  });
});
// What the modules need of a browser.
import { vi } from 'vitest';

export function browser(languages = ['en-US']) {
  const storage = () => {
    const kept = new Map<string, string>();
    return {
      getItem: (key: string) => kept.get(key) ?? null,
      setItem: (key: string, value: string) => void kept.set(key, String(value)),
      removeItem: (key: string) => void kept.delete(key),
    };
  };
  vi.stubGlobal('localStorage', storage());
  vi.stubGlobal('sessionStorage', storage());
  vi.stubGlobal('navigator', { languages });
  // Vue makes an element when it is loaded.
  vi.stubGlobal('document', { documentElement: { lang: 'en', dir: 'ltr' }, createElement: () => ({}) });
}

export interface Sent {
  method: string;
  path: string;
  headers: Record<string, string>;
  body: unknown;
}

/** Replaces `fetch`: `answer` gives the status and the body for each request. */
export function server(answer: (sent: Sent) => [number, unknown] | Promise<[number, unknown]>) {
  const requests: Sent[] = [];
  vi.stubGlobal('fetch', async (path: string, init: RequestInit) => {
    const sent = {
      method: init.method!,
      path,
      headers: init.headers as Record<string, string>,
      body: init.body === undefined ? undefined : JSON.parse(init.body as string),
    };
    requests.push(sent);
    const [status, body] = await answer(sent);
    const text = typeof body === 'string' ? body : body === null ? '' : JSON.stringify(body);
    return new Response(status === 204 ? null : text, { status });
  });
  return requests;
}

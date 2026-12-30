// Lo que ve un plugin además del lenguaje, y cómo se lo llama. Corre antes que el plugin, en su mismo contexto.
// `native` es lo único que comunica con el gateway, y el plugin no llega a él: ni archivos, ni procesos, ni variables
// de entorno. La red es `fetch`, que pasa por las reglas de salida.
(native) => {
  'use strict';

  // ─── Lo que se espera de afuera ────────────────────────────────────────────────────────────────
  const waiting = new Map();
  let last = 0;
  const start = (kind, data, body, done) => {
    const token = ++last;
    native.start(token, kind, JSON.stringify(data), body);
    waiting.set(token, done);
    return token;
  };

  const show = (value) => {
    if (typeof value === 'string') return value;
    if (value instanceof Error) return `${value.name}: ${value.message}`;
    try {
      return JSON.stringify(value) ?? String(value);
    } catch {
      return String(value);
    }
  };
  const print = (...values) => native.log(values.map(show).join(' '));

  // ─── Textos y bytes ────────────────────────────────────────────────────────────────────────────
  const bytesOf = (data) => {
    if (data instanceof Uint8Array) return data;
    if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    if (data instanceof ArrayBuffer) return new Uint8Array(data);
    throw new TypeError('expected an ArrayBuffer or a typed array');
  };

  class TextEncoder {
    get encoding() { return 'utf-8'; }
    encode(text = '') { return native.encode(String(text).toWellFormed()); }
  }

  class TextDecoder {
    #fatal;
    constructor(label = 'utf-8', { fatal = false } = {}) {
      if (!/^utf-?8$/i.test(label)) throw new RangeError(`The encoding '${label}' is not supported.`);
      this.#fatal = Boolean(fatal);
    }
    get encoding() { return 'utf-8'; }
    get fatal() { return this.#fatal; }
    decode(data) {
      if (data === undefined) return '';
      const text = native.decode(bytesOf(data).toBase64(), this.#fatal);
      return text.startsWith('\ufeff') ? text.slice(1) : text;
    }
  }

  // ─── Direcciones ───────────────────────────────────────────────────────────────────────────────
  class URLSearchParams {
    #pairs = [];
    #changed = () => {};
    constructor(init = '', changed) {
      if (typeof init === 'object' && init !== null) {
        const pairs = typeof init[Symbol.iterator] === 'function' ? [...init] : Object.entries(init);
        this.#pairs = pairs.map(([k, v]) => [String(k), String(v)]);
      } else {
        this.#pairs = JSON.parse(native.query(String(init).replace(/^\?/, '').toWellFormed()));
      }
      if (typeof changed === 'function') this.#changed = changed;
    }
    get size() { return this.#pairs.length; }
    append(name, value) { this.#pairs.push([String(name), String(value)]); this.#changed(this); }
    delete(name) { this.#pairs = this.#pairs.filter(([k]) => k !== String(name)); this.#changed(this); }
    get(name) { return this.#pairs.find(([k]) => k === String(name))?.[1] ?? null; }
    getAll(name) { return this.#pairs.filter(([k]) => k === String(name)).map(([, v]) => v); }
    has(name) { return this.#pairs.some(([k]) => k === String(name)); }
    set(name, value) {
      const at = this.#pairs.findIndex(([k]) => k === String(name));
      if (at < 0) return this.append(name, value);
      this.#pairs[at][1] = String(value);
      this.#pairs = this.#pairs.filter(([k], i) => i <= at || k !== String(name));
      this.#changed(this);
    }
    sort() { this.#pairs.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)); this.#changed(this); }
    forEach(each, self) { for (const [k, v] of this) each.call(self, v, k, this); }
    *keys() { for (const [k] of this) yield k; }
    *values() { for (const [, v] of this) yield v; }
    *entries() { for (const [k, v] of this.#pairs) yield [k, v]; }
    [Symbol.iterator]() { return this.entries(); }
    toString() { return native.form(JSON.stringify(this.#pairs.map((pair) => pair.map((s) => s.toWellFormed())))); }
  }

  const PARTS = ['protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'];
  class URL {
    #parts;
    #params;
    constructor(url, base) {
      this.#parts = JSON.parse(native.url(String(url), base === undefined ? null : String(base)));
    }
    static canParse(url, base) {
      return URL.parse(url, base) !== null;
    }
    static parse(url, base) {
      try {
        return new URL(url, base);
      } catch {
        return null;
      }
    }
    static {
      for (const part of PARTS) {
        Object.defineProperty(this.prototype, part, {
          enumerable: true,
          configurable: true,
          get() { return this.#parts[part]; },
          set(value) {
            this.#parts = JSON.parse(native.change(this.#parts.href, part, String(value)));
            if (part === 'search') this.#params = undefined;
          },
        });
      }
    }
    get href() { return this.#parts.href; }
    set href(value) { this.#parts = JSON.parse(native.url(String(value), null)); this.#params = undefined; }
    get origin() { return this.#parts.origin; }
    get searchParams() {
      this.#params ??= new URLSearchParams(this.search, (params) => {
        this.#parts = JSON.parse(native.change(this.#parts.href, 'search', params.toString()));
      });
      return this.#params;
    }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }

  // ─── Pedidos ───────────────────────────────────────────────────────────────────────────────────
  class AbortSignal {
    #listeners = [];
    aborted = false;
    reason = undefined;
    onabort = null;
    addEventListener(name, listener) { if (name === 'abort') this.#listeners.push(listener); }
    removeEventListener(name, listener) { this.#listeners = this.#listeners.filter((l) => l !== listener); }
    throwIfAborted() { if (this.aborted) throw this.reason; }
    static fire(signal, reason = new DOMException('This operation was aborted', 'AbortError')) {
      if (signal.aborted) return;
      signal.aborted = true;
      signal.reason = reason;
      const event = { type: 'abort', target: signal };
      for (const listener of [signal.onabort, ...signal.#listeners]) if (typeof listener === 'function') listener.call(signal, event);
    }
    static abort(reason) { const signal = new AbortSignal(); fire(signal, reason); return signal; }
    static timeout(ms) {
      const signal = new AbortSignal();
      setTimeout(() => fire(signal, new DOMException('The operation was aborted due to timeout', 'TimeoutError')), ms);
      return signal;
    }
  }
  const { fire } = AbortSignal;
  delete AbortSignal.fire;
  class AbortController {
    signal = new AbortSignal();
    abort(reason) { fire(this.signal, reason); }
  }

  class Headers {
    #all = new Map();
    constructor(init) {
      if (init === undefined || init === null) return;
      const pairs = typeof init[Symbol.iterator] === 'function' ? init : Object.entries(init);
      for (const [name, value] of pairs) this.append(name, value);
    }
    append(name, value) {
      const had = this.get(name);
      this.set(name, had === null ? value : `${had}, ${value}`);
    }
    delete(name) { this.#all.delete(String(name).toLowerCase()); }
    get(name) { return this.#all.get(String(name).toLowerCase()) ?? null; }
    has(name) { return this.#all.has(String(name).toLowerCase()); }
    set(name, value) { this.#all.set(String(name).toLowerCase(), String(value).trim()); }
    forEach(each, self) { for (const [k, v] of this) each.call(self, v, k, this); }
    keys() { return [...this.entries()].map(([k]) => k)[Symbol.iterator](); }
    values() { return [...this.entries()].map(([, v]) => v)[Symbol.iterator](); }
    entries() { return [...this.#all].sort(([a], [b]) => (a < b ? -1 : 1))[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
  }

  /** El cuerpo como bytes, y su tipo si se deduce. */
  const pack = (body) => {
    if (body === undefined || body === null) return [null, null];
    if (body instanceof URLSearchParams) return [native.encode(body.toString()), 'application/x-www-form-urlencoded;charset=UTF-8'];
    if (body instanceof ArrayBuffer || ArrayBuffer.isView(body)) return [bytesOf(body).slice(), null];
    return [native.encode(String(body).toWellFormed()), 'text/plain;charset=UTF-8'];
  };

  class Response {
    #bytes;
    #used = false;
    constructor(body, { status = 200, statusText = '', headers, url = '' } = {}) {
      const [bytes, type] = pack(body);
      this.#bytes = bytes ?? new Uint8Array();
      this.status = status;
      this.statusText = statusText;
      this.headers = new Headers(headers);
      if (type && !this.headers.has('content-type')) this.headers.set('content-type', type);
      this.url = url;
    }
    static json(data, init = {}) {
      const headers = new Headers(init.headers);
      if (!headers.has('content-type')) headers.set('content-type', 'application/json');
      return new Response(JSON.stringify(data), { ...init, headers });
    }
    get ok() { return this.status >= 200 && this.status < 300; }
    get bodyUsed() { return this.#used; }
    async bytes() {
      if (this.#used) throw new TypeError('Body is unusable: Body has already been read');
      this.#used = true;
      return this.#bytes;
    }
    async arrayBuffer() { return (await this.bytes()).slice().buffer; }
    async text() { return new TextDecoder().decode(await this.bytes()); }
    async json() { return JSON.parse(await this.text()); }
    clone() {
      if (this.#used) throw new TypeError('Body has already been consumed.');
      return new Response(this.#bytes, this);
    }
  }

  // Los demás esperan su turno acá, donde su contenido cuenta para la memoria del plugin.
  const AT_ONCE = 64;
  let active = 0;
  const queue = [];
  const turn = async () => {
    if (active >= AT_ONCE) await new Promise((resolve) => queue.push(resolve));
    else active += 1;
  };
  const release = () => {
    const next = queue.shift();
    if (next) next();
    else active -= 1;
  };

  const fetch = async (input, init) => {
    const options = { ...(typeof input === 'object' && !(input instanceof URL) ? input : {}), ...init };
    const { method = 'GET', signal, redirect = 'follow' } = options;
    const url = new URL(typeof input === 'object' && !(input instanceof URL) ? input.url : input).href;
    const headers = new Headers(options.headers);
    const [bytes, type] = pack(options.body);
    if (bytes && /^(get|head)$/i.test(method)) throw new TypeError('Request with GET/HEAD method cannot have body.');
    if (type && !headers.has('content-type')) headers.set('content-type', type);
    signal?.throwIfAborted();
    await turn();
    try {
      return await new Promise((resolve, reject) => {
        const data = { method: String(method), url, headers: [...headers], redirect };
        const token = start('fetch', data, bytes?.toBase64() ?? null, (error, meta, body) => {
          if (error !== undefined) reject(new TypeError(error));
          else resolve(new Response(body, { ...JSON.parse(meta), url }));
        });
        signal?.addEventListener('abort', () => {
          waiting.delete(token);
          reject(signal.reason);
        });
      });
    } finally {
      release();
    }
  };

  // ─── Lo demás ──────────────────────────────────────────────────────────────────────────────────
  const setTimeout = (run, ms = 0, ...args) => {
    if (typeof run !== 'function') throw new TypeError('The callback of setTimeout() must be a function.');
    return start('sleep', Math.max(0, Math.min(Number(ms) || 0, 2 ** 31)), null, () => {
      try {
        run(...args);
      } catch (error) {
        print('error in a timer:', error);
      }
    });
  };
  const clearTimeout = (token) => { waiting.delete(token); };

  const structuredClone = (value) => {
    const seen = new Map();
    const copy = (v) => {
      if (typeof v === 'function' || typeof v === 'symbol') throw new DOMException(`${String(v)} could not be cloned.`, 'DataCloneError');
      if (typeof v !== 'object' || v === null) return v;
      if (seen.has(v)) return seen.get(v);
      const keep = (made) => { seen.set(v, made); return made; };
      if (Array.isArray(v)) {
        const out = keep(new Array(v.length));
        for (const k of Object.keys(v)) out[k] = copy(v[k]);
        return out;
      }
      if (v instanceof Date) return keep(new Date(v.getTime()));
      if (v instanceof RegExp) return keep(new RegExp(v.source, v.flags));
      if (v instanceof ArrayBuffer) return keep(v.slice());
      if (v instanceof DataView) return keep(new DataView(copy(v.buffer), v.byteOffset, v.byteLength));
      if (ArrayBuffer.isView(v)) return keep(new v.constructor(copy(v.buffer), v.byteOffset, v.length));
      if (v instanceof Map) {
        const out = keep(new Map());
        for (const [k, x] of v) out.set(copy(k), copy(x));
        return out;
      }
      if (v instanceof Set) {
        const out = keep(new Set());
        for (const x of v) out.add(copy(x));
        return out;
      }
      if (v instanceof Error) {
        const out = keep(new Error(v.message));
        out.name = v.name;
        return out;
      }
      const out = keep({});
      for (const k of Object.keys(v)) out[k] = copy(v[k]);
      return out;
    };
    return copy(value);
  };

  const crypto = {
    getRandomValues(array) {
      if (array.byteLength > 65536) throw new DOMException('Too many bytes requested.', 'QuotaExceededError');
      bytesOf(array).set(native.random(array.byteLength));
      return array;
    },
    randomUUID() {
      const bytes = native.random(16);
      bytes[6] = (bytes[6] & 0x0f) | 0x40;
      bytes[8] = (bytes[8] & 0x3f) | 0x80;
      const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
      return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
    },
  };

  const console = Object.fromEntries(['log', 'info', 'warn', 'error', 'debug', 'trace'].map((level) => [level, print]));
  const visible = {
    AbortController, AbortSignal, Headers, Response, TextDecoder, TextEncoder, URL, URLSearchParams,
    clearTimeout, console, crypto, fetch, setTimeout, structuredClone,
  };
  for (const [name, value] of Object.entries(visible)) {
    Object.defineProperty(globalThis, name, { value, writable: true, configurable: true, enumerable: false });
  }

  // ─── Cómo se llama al plugin ───────────────────────────────────────────────────────────────────
  /** Lo que dice el motor cuando no da más. Vale también si el plugin lo cuenta con sus palabras. */
  const LIMIT = /out of memory|string too long|Maximum call stack size exceeded|too many requests and timers are waiting/;
  const NODE = /^'?(require|process|Buffer|module|exports|global|__dirname|__filename)'? is not defined$/;
  const reason = (error) => {
    // Ver `thrown` en vm.rs.
    if (error === null) return 'out of memory';
    const text = error instanceof Error ? error.message : String(error);
    const missing = NODE.exec(text);
    return missing ? `'${missing[1]}' is not available: plugins run in a sandbox, without Node.js.` : text;
  };
  const wellFormed = (_, v) => (typeof v === 'string' ? v.toWellFormed() : v);
  const json = (value) => {
    const text = JSON.stringify(value) ?? 'null';
    // La mitad de un emoji cortado no se puede leer del otro lado.
    return /\\ud[89a-f]/i.test(text) ? JSON.stringify(value, wellFormed) : text;
  };
  const settle = (id, promise) => {
    promise.then(
      (value) => native.settle(id, 'ok', json(value)),
      // Si no se puede escribir la respuesta también es un error.
    ).catch((error) => {
      let [kind, text] = ['error', 'the plugin threw something that cannot be shown'];
      try {
        text = reason(error);
        if (LIMIT.test(text)) kind = 'limit';
      } catch { /* queda ese */ }
      native.settle(id, kind, text.toWellFormed());
    });
  };

  let plugin;
  const methods = (object) => Object.keys(object ?? {}).filter((name) => typeof object[name] === 'function');
  return {
    /** Espera a que el módulo termine de cargar y cuenta qué trae. */
    load(id, ready, module) {
      settle(id, (async () => {
        await ready;
        plugin = module.default ?? module.plugin;
        if (!plugin || typeof plugin !== 'object' || !('manifest' in plugin)) {
          throw new Error('module does not default-export a plugin object with a manifest');
        }
        const { server } = plugin;
        return {
          manifest: plugin.manifest,
          hooks: 'hooks' in plugin && typeof plugin.hooks === 'object' ? methods(plugin.hooks) : undefined,
          server: ['listTools', 'callTool', 'listResources', 'readResource', 'listPrompts', 'getPrompt'].filter((name) => typeof server?.[name] === 'function'),
        };
      })());
    },
    hook(id, input) {
      settle(id, (async () => {
        const { method, field, content, config, canDeny, context } = JSON.parse(input);
        const ctx = { ...context, [field]: content, config, log: (message) => native.log(String(message)) };
        if (canDeny) {
          // Frena en el momento: lo que pase después, un error incluido, no lo deshace.
          ctx.deny = (why) => {
            let text = 'Blocked by a plugin.';
            try {
              text = String(why ?? text).toWellFormed();
            } catch { /* queda ese */ }
            native.settle(id, 'deny', text);
          };
        }
        await plugin.hooks[method](ctx);
        return ctx[field];
      })());
    },
    server(id, input) {
      settle(id, (async () => {
        const { method, args } = JSON.parse(input);
        return plugin.server[method](...args);
      })());
    },
    event(token, error, meta, body) {
      const done = waiting.get(token);
      waiting.delete(token);
      done?.(error, meta, body);
    },
  };
};

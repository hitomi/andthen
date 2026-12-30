// Adapted from Native Shell's native-shell-services 0.1.0 (src/prelude.js).
// Copyright 2026 Longbridge. Apache-2.0, see ../vendor/LICENSE-APACHE.
// Uses async native handles, streaming bodies and incremental UTF-8 decoding.
(function (n, g) {
  "use strict";

  const define = (name, value) =>
    Object.defineProperty(g, name, { value, writable: true, configurable: true, enumerable: false });

  function invoke(callback, ...args) {
    const report = error => n.report(String(error) + (error?.stack ?? ""));
    try {
      Promise.resolve(callback(...args)).catch(report);
    } catch (error) {
      report(error);
    }
  }

  function toBytes(x, what) {
    if (x instanceof Uint8Array) return x;
    if (x instanceof ArrayBuffer) return new Uint8Array(x);
    if (ArrayBuffer.isView(x)) return new Uint8Array(x.buffer, x.byteOffset, x.byteLength);
    throw new TypeError(`${what}: expected a string, ArrayBuffer or typed array`);
  }

  const timers = new Map();
  let nextTimer = 0;
  function timer(repeat, callback, delay, args) {
    const id = ++nextTimer;
    const ms = Math.min(2147483647, Math.max(0, Number(delay) || 0));
    const tick = async () => {
      const [done, cancel] = n.sleep(ms);
      timers.set(id, cancel);
      if (!await done || !timers.has(id)) return;
      if (!repeat) timers.delete(id);
      invoke(callback, ...args);
      if (repeat && timers.has(id)) tick();
    };
    tick();
    return id;
  }
  define("setTimeout", (fn, ms, ...args) => timer(false, fn, ms, args));
  define("setInterval", (fn, ms, ...args) => timer(true, fn, ms, args));
  define("clearTimeout", id => {
    timers.get(id)?.();
    timers.delete(id);
  });
  define("clearInterval", g.clearTimeout);
  // LLRT's timeout uses its own timer queue, which this host does not poll.
  AbortSignal.timeout = ms => {
    const controller = new AbortController();
    setTimeout(() => controller.abort(new DOMException("Timed out", "TimeoutError")), ms);
    return controller.signal;
  };

  class TextEncoder {
    get encoding() {
      return "utf-8";
    }
    encode(input = "") {
      return n.utf8_encode(String(input));
    }
  }

  class TextDecoder {
    #fatal;
    #ignoreBOM;
    constructor(label = "utf-8", options = {}) {
      const name = String(label).trim().toLowerCase();
      if (name !== "utf-8" && name !== "utf8" && name !== "unicode-1-1-utf-8") {
        throw new RangeError(`TextDecoder: unsupported encoding "${label}" (only utf-8)`);
      }
      this.#fatal = !!(options && options.fatal);
      this.#ignoreBOM = !!(options && options.ignoreBOM);
    }
    get encoding() {
      return "utf-8";
    }
    get fatal() {
      return this.#fatal;
    }
    get ignoreBOM() {
      return this.#ignoreBOM;
    }
    #decode;
    decode(input = new Uint8Array(), { stream = false } = {}) {
      const decode = this.#decode ?? n.decoder(this.#fatal, this.#ignoreBOM);
      this.#decode = stream ? decode : undefined;
      return decode(toBytes(input, "TextDecoder.decode"), !stream);
    }
  }

  define("TextEncoder", TextEncoder);
  define("TextDecoder", TextDecoder);

  class Headers {
    #list = [];
    constructor(init) {
      if (init == null) return;
      if (init instanceof Headers) init = init.entries();
      if (typeof init[Symbol.iterator] === "function") {
        for (const pair of init) {
          const p = [...pair];
          if (p.length !== 2) throw new TypeError("Headers: each pair needs exactly two items");
          this.append(p[0], p[1]);
        }
      } else {
        for (const k of Object.keys(init)) this.append(k, init[k]);
      }
    }
    append(k, v) {
      this.#list.push([String(k).toLowerCase(), String(v)]);
    }
    set(k, v) {
      this.delete(k);
      this.append(k, v);
    }
    delete(k) {
      k = String(k).toLowerCase();
      this.#list = this.#list.filter((p) => p[0] !== k);
    }
    get(k) {
      k = String(k).toLowerCase();
      const values = this.#list.filter((p) => p[0] === k).map((p) => p[1]);
      return values.length ? values.join(", ") : null;
    }
    has(k) {
      k = String(k).toLowerCase();
      return this.#list.some((p) => p[0] === k);
    }
    *entries() {
      const names = [...new Set(this.#list.map((p) => p[0]))].sort();
      for (const k of names) yield [k, this.get(k)];
    }
    *keys() {
      for (const [k] of this.entries()) yield k;
    }
    *values() {
      for (const [, v] of this.entries()) yield v;
    }
    forEach(fn, thisArg) {
      for (const [k, v] of this.entries()) fn.call(thisArg, v, k, this);
    }
    [Symbol.iterator]() {
      return this.entries();
    }
  }

  class Response {
    #used = false;
    constructor(head, request, signal) {
      this.status = head.status;
      this.statusText = head.statusText;
      this.headers = new Headers(head.headers);
      this.ok = this.status >= 200 && this.status < 300;
      this.url = head.url;
      this.body = null;
      if (!request) return;

      const abort = () => {
        request.cancel();
        controller.error(signal.reason);
        finish();
      };
      const finish = () => {
        signal?.removeEventListener("abort", abort);
        controller = null;
      };
      let controller;
      this.body = new ReadableStream({
        start(c) {
          controller = c;
          signal?.addEventListener("abort", abort);
        },
        pull: async c => {
          this.#used = true;
          try {
            const chunk = await request.read();
            if (!controller) return;
            if (chunk) c.enqueue(chunk);
            else {
              finish();
              c.close();
            }
          } catch (error) {
            finish();
            throw error;
          }
        },
        cancel: () => {
          this.#used = true;
          request.cancel();
          finish();
        }
      }, { highWaterMark: 0 });
    }
    get bodyUsed() {
      return this.#used;
    }
    #consume() {
      if (this.#used || this.body?.locked) throw new TypeError("Response body already consumed");
      if (this.body) this.#used = true;
      return this.body ?? [];
    }
    async bytes() {
      const body = this.#consume();
      const chunks = [];
      let size = 0;
      for await (const chunk of body) {
        chunks.push(chunk);
        size += chunk.length;
      }
      const bytes = new Uint8Array(size);
      let offset = 0;
      for (const chunk of chunks) {
        bytes.set(chunk, offset);
        offset += chunk.length;
      }
      return bytes;
    }
    async arrayBuffer() {
      return (await this.bytes()).buffer;
    }
    async text() {
      const parts = [];
      const decoder = new TextDecoder();
      for await (const chunk of this.#consume()) parts.push(decoder.decode(chunk, { stream: true }));
      parts.push(decoder.decode());
      return parts.join("");
    }
    async json() {
      return JSON.parse(await this.text());
    }
  }

  async function fetch(input, init) {
    init = init || {};
    const url =
      input instanceof URL ? input.href : input !== null && typeof input === "object" && "url" in input ? input.url : String(input);
    const method = init.method === undefined ? "GET" : String(init.method).toUpperCase();
    const headers = [...new Headers(init.headers)];
    const hasType = headers.some((p) => p[0] === "content-type");
    let body;
    if (init.body != null) {
      if (typeof init.body === "string") {
        body = n.utf8_encode(init.body);
        if (!hasType) headers.push(["content-type", "text/plain;charset=UTF-8"]);
      } else if (init.body instanceof URLSearchParams) {
        body = n.utf8_encode(init.body.toString());
        if (!hasType) headers.push(["content-type", "application/x-www-form-urlencoded;charset=UTF-8"]);
      } else {
        body = toBytes(init.body, "fetch(url, options).body");
      }
    }
    const { signal } = init;
    signal?.throwIfAborted();
    const request = n.fetch({ url, method, headers, body });
    signal?.addEventListener("abort", request.cancel);
    try {
      const head = await request.head;
      signal?.throwIfAborted();
      if (method === "HEAD" || [204, 205, 304].includes(head.status)) {
        request.cancel();
        return new Response(head);
      }
      return new Response(head, request, signal);
    } catch (error) {
      signal?.throwIfAborted();
      throw error;
    } finally {
      signal?.removeEventListener("abort", request.cancel);
    }
  }

  define("Headers", Headers);
  define("Response", Response);
  define("fetch", fetch);

  // --- WebSocket ------------------------------------------------------------

  class WebSocket extends EventTarget {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
    #socket;
    #url;
    #state = 0;
    #protocol = "";
    onopen = null;
    onmessage = null;
    onerror = null;
    onclose = null;
    constructor(url, protocols) {
      super();
      url = url instanceof URL ? url.href : String(url);
      const list = protocols === undefined ? [] : typeof protocols === "string" ? [protocols] : [...protocols].map(String);
      this.#url = url;
      this.#socket = n.ws_open(url, list, async (type, data, reason, wasClean) => {
        if (type === "open") {
          if (this.#state !== WebSocket.CONNECTING) return;
          this.#state = WebSocket.OPEN;
          this.#protocol = data;
          this.#emit(type, {});
        } else if (type === "message") {
          if (this.#state === WebSocket.OPEN) this.#emit(type, { data, origin: new URL(url).origin });
        } else if (type === "error") {
          this.#emit(type, { message: data });
        } else if (type === "close") {
          this.#state = WebSocket.CLOSED;
          this.#emit(type, { code: data, reason, wasClean });
        }
        // Let promise continuations run before Rust dispatches another buffered frame.
        await 0;
      });
    }
    get url() {
      return this.#url;
    }
    get readyState() {
      return this.#state;
    }
    get protocol() {
      return this.#protocol;
    }
    get extensions() {
      return "";
    }
    get binaryType() {
      return "arraybuffer";
    }
    set binaryType(v) {
      if (v !== "arraybuffer") throw new SyntaxError('WebSocket.binaryType: only "arraybuffer" is supported');
    }
    send(data) {
      if (this.#state === 0) throw new DOMException("WebSocket is still connecting", "InvalidStateError");
      if (this.#state !== 1) return;
      this.#socket.send(typeof data === "string" ? data : toBytes(data, "WebSocket.send"));
    }
    close(code, reason) {
      if (code !== undefined && code !== 1000 && (code < 3000 || code > 4999)) {
        throw new DOMException("Close code must be 1000 or 3000–4999", "InvalidAccessError");
      }
      reason = reason === undefined ? "" : String(reason);
      if (n.utf8_encode(reason).length > 123) throw new SyntaxError("WebSocket.close: reason over 123 bytes");
      if (this.#state >= 2) return;
      this.#socket.close(code ?? 1000, reason);
      this.#state = WebSocket.CLOSING;
    }
    // EventTarget ignores a listener's returned promise. Observe it just like
    // onmessage, preserving callback identity for removeEventListener.
    #listeners = new WeakMap();
    addEventListener(type, callback, options) {
      if (!callback) return;
      if (!this.#listeners.has(callback)) {
        this.#listeners.set(callback, event => invoke(callback.bind(this), event));
      }
      super.addEventListener(type, this.#listeners.get(callback), { once: !!options?.once });
    }
    removeEventListener(type, callback) {
      const listener = this.#listeners.get(callback);
      if (listener) super.removeEventListener(type, listener);
    }
    #emit(type, data) {
      const event = Object.assign(new Event(type), data, { target: this, currentTarget: this });
      const handler = this["on" + type];
      if (typeof handler === "function") invoke(handler.bind(this), event);
      invoke(() => this.dispatchEvent(event));
    }
  }

  define("WebSocket", WebSocket);
});

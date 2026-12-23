// Runs in every panel page before its own scripts, and gives them `window.flycode`.
(() => {
  const host = window.webkit.messageHandlers.flycode;
  // Tells this load of the page from an earlier one, whose answers may still arrive.
  const page = crypto.randomUUID();
  const pending = new Map();
  const listeners = new Map();
  let requestCount = 0;

  class HostError extends Error {
    constructor({ code, message, data }) {
      super(message);
      this.name = "HostError";
      this.code = code;
      this.data = data;
    }
  }

  const flycode = Object.freeze({
    /** Calls a method of the editor and resolves to its result. */
    request(method, params = {}) {
      return new Promise((resolve, reject) => {
        const id = `${page}:${++requestCount}`;
        pending.set(id, { resolve, reject });
        host.postMessage(JSON.stringify({ id, method, params }));
      });
    },

    /** Calls `listener` with the payload of every `event`. Returns a function that stops it. */
    on(event, listener) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(listener);
      return () => listeners.get(event).delete(listener);
    },
  });

  const receive = (message) => {
    if (message.theme) {
      const root = document.documentElement;
      root.dataset.appearance = message.theme.appearance;
      root.style.colorScheme = message.theme.appearance;
      for (const [name, value] of Object.entries(message.theme.variables)) {
        root.style.setProperty(`--flycode-${name}`, value);
      }
    } else if (message.event) {
      for (const listener of listeners.get(message.event) ?? []) {
        try {
          listener(message.payload);
        } catch (error) {
          console.error(error);
        }
      }
    } else {
      const request = pending.get(message.id);
      if (!request) return;
      pending.delete(message.id);
      if (message.error) request.reject(new HostError(message.error));
      else request.resolve(message.result);
    }
  };

  Object.defineProperty(window, "flycode", { value: flycode });
  Object.defineProperty(window, "__flycodeReceive", { value: receive });
})();

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const html = fs.readFileSync(path.join(__dirname, '../src/console.html'), 'utf8');
const [markup, script] = html.split(/<\/?script>/);
const projects = [
  {project_id: 'project:A', name: 'Project A', genre: 'test'},
  {project_id: 'project:B', name: 'Project B', genre: 'test'},
];

function settle() {
  return new Promise(resolve => setImmediate(resolve));
}

function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return {promise, resolve, reject};
}

function makeConsole({holdInitialization = false, holdProjects = false} = {}) {
  const requests = [];
  const calls = [];
  const streams = [];
  const nodes = new Map();
  const nav = [];
  const documentEvents = new Map();
  const initial = deferred();
  let activeElement = null;

  function node(tag, attributes = {}) {
    let content = '', value = attributes.value || '';
    const children = [];
    const events = new Map();
    const classNames = new Set((attributes.class || '').split(' '));
    const matches = (element, selector) => {
      if (selector.startsWith('.')) return element.classList.contains(selector.slice(1));
      const attribute = /^(?:button)?\[data-([a-z]+)\]$/.exec(selector)?.[1];
      return attribute && Object.hasOwn(element.dataset, attribute);
    };
    const element = {
      id: attributes.id,
      get value() { return value; },
      set value(next) {
        if (this.id?.endsWith('-project') && !content.includes(`value="${next}"`)) value = '';
        else value = next;
      },
      disabled: Object.hasOwn(attributes, 'disabled'),
      open: false,
      textContent: '',
      dataset: Object.fromEntries(Object.entries(attributes)
        .filter(([key]) => key.startsWith('data-')).map(([key, value]) => [key.slice(5), value])),
      classList: {
        add(name) { classNames.add(name); },
        remove(name) { classNames.delete(name); },
        contains(name) { return classNames.has(name); },
      },
      get isConnected() { return this.parent?.isConnected ?? nodes.get(this.id) === this; },
      get innerHTML() { return content; },
      set innerHTML(value) {
        this.replaceChildren();
        content = value;
        if (tag === 'select') this.value = /<option value="([^"]*)"/.exec(value)?.[1] || '';
        for (const match of value.matchAll(/<(button|details|div|p|textarea|select)\b([^>]*)>/g)) {
          const attrs = readAttributes(match[2]);
          if (attrs.id || Object.keys(attrs).some(key => key.startsWith('data-'))) {
            this.append(node(match[1], attrs));
          }
        }
        for (const child of children) {
          if (child.id?.startsWith('editorial-status-')) child.value = 'accepted';
        }
      },
      children,
      parent: null,
      append(child) { children.push(child); child.parent = this; },
      appendChild(child) { this.append(child); },
      replaceChildren() {
        for (const child of children.splice(0)) child.parent = null;
        content = '';
      },
      querySelectorAll(selector) {
        return children.flatMap(child => [
          ...(matches(child, selector) ? [child] : []), ...child.querySelectorAll(selector),
        ]);
      },
      querySelector(selector) { return this.querySelectorAll(selector)[0] || null; },
      closest(selector) { return matches(this, selector) ? this : this.parent?.closest(selector); },
      setAttribute(key, value) { this[key] = value; },
      scrollIntoView() { this.scrolled = true; },
      focus() { activeElement = this; },
      setSelectionRange(start, end, direction) {
        this.selectionStart = start; this.selectionEnd = end; this.selectionDirection = direction;
      },
      addEventListener(type, handler, options = {}) {
        if (!events.has(type)) events.set(type, []);
        events.get(type).push({handler, once: options.once});
      },
      dispatch(type) {
        // Capture the bubble path before any handler can replace the contents.
        const bubbles = this.isConnected;
        const event = {target: this, currentTarget: this};
        this['on' + type]?.(event);
        for (const listener of [...(events.get(type) || [])]) {
          if (listener.once) events.get(type).splice(events.get(type).indexOf(listener), 1);
          listener.handler(event);
        }
        if (bubbles) documentEvents.get(type)?.(event);
      },
      click() { if (!this.disabled) this.dispatch('click'); },
    };
    return element;
  }

  function readAttributes(source) {
    return Object.fromEntries([...source.matchAll(/([\w-]+)(?:="([^"]*)")?/g)]
      .map(([, key, value]) => [key, value ?? '']));
  }

  for (const match of markup.matchAll(/<([a-z]+)\b([^>]*\b(?:id|data-pane)="[^"]+"[^>]*)>/g)) {
    const attrs = readAttributes(match[2]);
    const element = node(match[1], attrs);
    if (attrs.id) nodes.set(attrs.id, element);
    if (attrs['data-pane']) nav.push(element);
  }
  const element = id => {
    const find = n => n.id === id ? n : n.children.map(find).find(Boolean);
    return nodes.get(id) || [...nodes.values()].map(find).find(Boolean) || null;
  };
  const response = (result, headers = {}) => ({
    ok: true, headers: {get: key => headers[key] || null}, json: async () => result,
  });
  const fetch = (url, options) => {
    if (url === '/console/api/projects' && !holdProjects) return Promise.resolve(response({projects}));
    const body = options?.body && JSON.parse(options.body);
    if (body?.method === 'initialize') {
      return (holdInitialization ? initial.promise : Promise.resolve()).then(() =>
        response({result: {protocolVersion: '2025-03-26'}}, {'Mcp-Session-Id': 'session'}));
    }
    if (body?.method === 'notifications/initialized') return Promise.resolve(response(null));
    const pending = deferred();
    const key = body?.params?.name || body?.params?.uri || url;
    if (body?.method === 'tools/call') calls.push({name: key, args: body.params.arguments});
    requests.push({
      key,
      resolve(value) {
        if (body?.method === 'tools/call') value = {result: {structuredContent: value}};
        if (body?.method === 'resources/read') value = {result: {contents: [{text: JSON.stringify(value)}]}};
        pending.resolve(response(value));
      },
      reject: pending.reject,
    });
    return pending.promise;
  };

  const context = vm.createContext({
    AbortSignal,
    fetch,
    document: {
      get activeElement() { return activeElement; },
      getElementById: element,
      createElement: node,
      querySelectorAll: selector => selector === 'nav button' ? nav : [...nodes.values()].filter(n => n.classList.contains('pane')),
      addEventListener(type, handler) { documentEvents.set(type, handler); },
    },
    EventSource: class {
      constructor(url) { this.url = url; this.closed = false; this.events = new Map(); streams.push(this); }
      addEventListener(type, handler) { this.events.set(type, handler); }
      close() { this.closed = true; }
    },
  });
  vm.runInContext(script, context);

  const request = key => {
    const i = requests.findIndex(pending => pending.key === key);
    assert.notEqual(i, -1, 'expected request for ' + key);
    return requests.splice(i, 1)[0];
  };
  const switchPane = name => nav.find(b => b.dataset.pane === name).click();
  const select = (id, value, type = 'change') => { element(id).value = value; element(id).dispatch(type); };

  return {
    calls, element, request, requests, streams, switchPane, select,
    get activeElement() { return activeElement; },
    finishInitialization: initial.resolve, failInitialization: initial.reject,
  };
}

module.exports = {makeConsole, projects, settle};
